//! Draws on the host GPU (decision 0007, step 3). A list keeps the state
//! the title sets for its draws (pipeline, descriptor heaps, root
//! arguments, vertex and index buffers, targets); each draw then brings the
//! host list up to date: the host pipeline and our root signature, the
//! user data the translated shaders read, the host copies of the buffers
//! and descriptors they read, and the states of the textures involved.
//! State the host keeps across draws (viewports, scissors, blend factor,
//! stencil reference, topology, targets) is set on the host list as the
//! title sets it.

use std::sync::atomic::{AtomicU64, Ordering};

use victory_shader::resource::RootIndexedView;
use victory_shader::{ResourceType, RootType, UsedResource};

use crate::descriptor::View;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

/// Shader interface metadata shared by every pipeline variant and draw.
pub(crate) struct TablePlan {
    groups: Vec<TableGroup>,
    // Direct entries can interleave slots. Preserve their declaration order
    // when recording resource reads, writes, and transitions.
    direct: Vec<(usize, usize)>,
}

struct TableGroup {
    slot: u8,
    has_cbv: bool,
    has_uav: bool,
    max_dword: u32,
    entries: Vec<UsedResource>,
    indexed: Vec<RootIndexedView>,
    // Descriptor number -> first declaration, matching the bind-time search.
    by_descriptor: Vec<(u32, usize)>,
    /// (Fox T, `VICTORY_TABLE_NAMED_ONLY`) The descriptors of the table the
    /// program can read (`HostShader::table_reads`) and those its used-resource
    /// list names, sorted; `None`: any (read at a computed place, picked by a
    /// root constant, or not known).
    named: Option<Vec<u32>>,
}

impl TablePlan {
    pub(crate) fn new(used: &[UsedResource], indexed: &[RootIndexedView], reads: Option<&[(u8, u32)]>) -> Self {
        let mut slots: Vec<_> = used
            .iter()
            .filter(|u| u.root == RootType::Table)
            .map(|u| u.slot)
            .collect();
        slots.sort_unstable();
        slots.dedup();
        let mut groups: Vec<_> = slots
            .iter()
            .map(|&slot| TableGroup {
                slot,
                has_cbv: false,
                has_uav: false,
                max_dword: 0,
                entries: Vec::new(),
                by_descriptor: Vec::new(),
                indexed: indexed.iter().filter(|v| v.table_slot == slot).copied().collect(),
                named: None,
            })
            .collect();
        let mut direct = Vec::new();
        for &u in used.iter().filter(|u| u.root == RootType::Table) {
            let i = slots
                .binary_search(&u.slot)
                .expect("table slot collected from these declarations");
            let group = &mut groups[i];
            group.has_cbv |= u.kind == ResourceType::Cbv;
            group.has_uav |= u.kind == ResourceType::Uav;
            group.max_dword = group.max_dword.max(u.table_offset_dwords);
            direct.push((i, group.entries.len()));
            group
                .by_descriptor
                .push((u.table_offset_dwords / 8, group.entries.len()));
            group.entries.push(u);
        }
        for group in &mut groups {
            group.by_descriptor.sort_unstable();
            group.by_descriptor.dedup_by_key(|item| item.0);
            group.named = reads.and_then(|reads| {
                let mut named: Vec<u32> = group.by_descriptor.iter().map(|d| d.0).collect();
                for &(_, k) in reads.iter().filter(|r| r.0 == group.slot) {
                    if k == u32::MAX {
                        return None;
                    }
                    named.push(k);
                }
                named.sort_unstable();
                named.dedup();
                group.indexed.is_empty().then_some(named)
            });
        }
        Self { groups, direct }
    }
}

impl TableGroup {
    fn entry(&self, descriptor: u32) -> Option<&UsedResource> {
        let i = self
            .by_descriptor
            .binary_search_by_key(&descriptor, |item| item.0)
            .ok()?;
        Some(&self.entries[self.by_descriptor[i].1])
    }

    fn needs_snapshot(&self, heap: &crate::descriptor::Heap, host_count: u32, table: u64) -> bool {
        let index_at = |dword: u32| {
            table
                .checked_add(u64::from(dword) * 4)
                .and_then(|end| heap.index(end))
        };
        match index_at(self.max_dword) {
            Some(i) => i >= host_count,
            None => self
                .entries
                .iter()
                .any(|u| index_at(u.table_offset_dwords).is_some_and(|i| i >= host_count)),
        }
    }
}

/// A root argument as the title set it.
#[derive(Debug, Clone, Default)]
enum Root {
    #[default]
    None,
    /// A descriptor table's first descriptor (an address in a heap).
    Table(u64),
    Constants(Vec<u32>),
    /// A root view's GPU address.
    View(u64),
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct IndexView {
    address: u64,
    size: u32,
    format: u32,
}

/// Host states of a depth target, and of a texture shaders read.
const DEPTH_WRITE: u32 = 0x10;
const DEPTH_READ: u32 = 0x20;
const SHADER_RESOURCE: u32 = 0x40 | 0x80;

thread_local! {
    /// While a draw is prepared (`State::bind`, then its targets' states):
    /// the depth target the draw only tests (0: none, or one it writes),
    /// and whether a view its shaders read is of that same texture.
    static TESTED_DEPTH: std::cell::Cell<(usize, bool)> =
        const { std::cell::Cell::new((0, false)) };
    /// While a stage's tables are walked (`State::tables`): whether that
    /// stage's shader can store to buffers (`Translated::stores`).
    static STORES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// While `State::early_textures` runs the texture pass: the
    /// milliseconds and the bytes that run may take, in place of the
    /// pass's own per frame.
    static PASS_BUDGET: std::cell::Cell<Option<(u64, u64, bool)>> = const { std::cell::Cell::new(None) };
}

/// The milliseconds of every frame the pass that uploads textures picked
/// by index takes before a shader that picks by index has asked for it
/// (`VICTORY_EARLY_TEXTURES_MS`, 12; 0: never, as before), and the
/// milliseconds it may take just before a draw of the title's decoration
/// bake (`VICTORY_BAKE_TEXTURES_MS`, 1500; 0: nothing special).
///
/// The pass ran only from the first world frame on, where it met some
/// 24,000 slots at once and needed 60-80 frames for them. The title bakes
/// its characters' skin and decorations into textures of its own while it
/// loads, 159-1,165 frames before that (runs 156-174), with a pixel shader
/// that picks its sources by index: whatever was not on the card then was
/// baked as nothing, once, for the run. On the console a texture is there
/// when its bytes are.
fn early_budgets() -> (u64, u64) {
    static MS: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        let ms = |name: &str, default: u64| {
            victory_core::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(default)
        };
        (ms("VICTORY_EARLY_TEXTURES_MS", 12), ms("VICTORY_BAKE_TEXTURES_MS", 1500))
    })
}

/// Whether a draw of the title's bake finds the textures it picks by index
/// as title memory has them at that moment (`VICTORY_BAKE_EXACT=0`: as the
/// pass leaves them, as before). The pass looks at a slot whose memory was
/// written or mapped a frame or two later, by when the rest of it has
/// landed, and at one uploaded whole a few frames later again, for a title
/// that fills memory unnoticed: a bake in between took the bytes from before
/// (another texture's), and what it bakes stays: coloured specks all over
/// the waitress's face for the whole diner scene (run n01), none in other
/// runs. So the pass ahead of a bake takes those slots too, and its uploads
/// wait for title memory that is being remapped (`crate::texture` `BAKING`).
fn bake_exact() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_BAKE_EXACT").is_none_or(|v| v != "0"))
}

/// Whether a texture found changed with nothing to tell of it is looked at
/// again in the next frame (`VICTORY_RECHECK_SOON=0`: after four, as
/// before).
fn recheck_soon() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_RECHECK_SOON").is_none_or(|v| v != "0"))
}

/// Frames ahead the pass before a bake takes slots from that are due only
/// then ([`bake_exact`]): those of notices (1 and 2), and the first looks
/// again ([`RECHECK_FRAMES`]), these at the frame's first bake alone (a
/// look reads 48 KiB, and a frame bakes up to sixteen times).
const BAKE_AHEAD: [u64; 2] = [12, 2];

/// What [`crate::descriptor::host::HostHeap::texture_news`] said when the
/// pass before a bake last served all there was, plus one (0: it did not):
/// until something is new, the next bakes of the frame need no pass.
static BAKE_SERVED: AtomicU64 = AtomicU64::new(0);

/// Free-threaded wrapper around a reusable upload-only [`HostList`] protected
/// by [`BAKE_UPLOAD`]. D3D12 command allocators, lists, and retained COM
/// resources are free-threaded when externally synchronized.
struct BakeList(HostList);
// SAFETY: accessed exclusively under `BAKE_UPLOAD`'s mutex.
unsafe impl Send for BakeList {}

/// Serializes synchronous one-shot ped/decoration bake uploads across
/// concurrent `VICTORY_THIN=1` recording threads and owns the reusable
/// upload-only host command list.
static BAKE_UPLOAD: std::sync::Mutex<Option<BakeList>> = std::sync::Mutex::new(None);

/// Pending descriptor publications for a synchronous bake upload pass: slots
/// stay on `neutral()` (or their previous compatible view) until the dedicated
/// upload list has finished executing on the host GPU.
struct BakeSync {
    publish: Vec<(u32, u64, u64)>,
    keep: Vec<std::sync::Arc<crate::resource::HostTexture>>,
}

/// The pixel shaders of the title's decoration bake (the title:
/// `PS_BakeDecorations_*`), by the first 16 hex digits of their hash as the
/// frame listings print it. They draw into a 256x256 corner of 2048x2048
/// targets and name no texture in a table.
pub(crate) const BAKE_PIXEL_SHADERS: [&str; 7] = [
    "c0a7fe77b1862e10",
    "0d1575a396dfe513",
    "b7cfd8dda91ebb6b",
    "280967ad158cee0b",
    "fa455c8a3c32577b",
    "d126bcae5d5d8d26",
    "fcee612943c008e0",
];

/// Geometry stages shared by every ped texture compositor / decoration bake
/// permutation (`vertex 089d6271be6650ef` fullscreen-triangle ped baker and
/// `mesh d4111a6e6ea49d91` decoration projection mesh), catching pixel-shader
/// permutations beyond `BAKE_PIXEL_SHADERS`.
const BAKE_GEOMETRY_SHADERS: [&str; 2] = ["089d6271be6650ef", "d4111a6e6ea49d91"];

/// Since the start: early runs of the texture pass, and those of them
/// made for a bake draw.
pub(crate) static EARLY_TEXTURE_PASSES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Whether a buffer range a shader names through an unordered access view
/// is given to shaders as written (snapshot before the submission, compare
/// and write back after) only if that shader's code can store to buffers.
/// The title binds buffers its shaders only read through such views, and
/// every range declared costs a snapshot and a compare of its bytes: 3.97
/// GB a frame in 31 submissions, 0.49 s of snapshots and 0.28 s of
/// comparing (run 28). On by default; `VICTORY_WRITE_SKIP=0` declares
/// every such range, as before.
fn write_skip() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_WRITE_SKIP").is_none_or(|v| v != "0"))
}

/// A run of indirect records clamped in one pass ([`windows`]): the host
/// copy they came from (its number), their kind and stride, the offset of
/// the first in that copy, how many, and the list's scratch buffer that
/// holds them clamped, record `i` at `i * step`.
#[derive(Clone)]
struct Window {
    copy: u64,
    kind: u32,
    stride: u32,
    /// How far apart the records are in the copy, and in the scratch
    /// buffer: what the title walks them by ([`windows`]).
    step: u32,
    base: u64,
    records: u32,
    scratch: ID3D12Resource,
}

/// `VICTORY_SAME_HOST_HEAPS=1` (default off): a change of title heaps
/// that leaves the host heaps as they are skips `SetDescriptorHeaps` and the root signature's
/// reset.
fn same_host_heaps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_SAME_HOST_HEAPS").is_some_and(|v| v == "1"))
}

/// Title heap changes that set the host heaps, and that found them set already
/// ([`same_host_heaps`]), since the start.
pub(crate) static HEAPS_SET: AtomicU64 = AtomicU64::new(0);
pub(crate) static SAME_HOST_HEAPS: AtomicU64 = AtomicU64::new(0);

/// The most records clamped in one pass ([`windows`]).
const WINDOW_MOST: u64 = 64;

/// Whether indirect draws that read record after record of one argument
/// buffer are clamped a window at a time (`VICTORY_INDIRECT_WINDOW=1`; off
/// by default).
///
/// The title issues its mesh draws one record per call, each from the next
/// slot of the same argument buffer: 3,460 a frame in gameplay, and before
/// each our clamp ran as a compute dispatch of its own between two waits,
/// so the card went from drawing to compute and back for every record. In
/// the timing run of the lit scene (run 79) a shadow draw of next to
/// nothing cost 14-16 microseconds, 4,126 records a frame.
///
/// With the switch, when a draw asks for a record a short step after the
/// one drawn before, the clamp takes that record and the ones that step
/// apart after it (16, then twice as many each time, [`WINDOW_MOST`] at
/// most, never past the buffer) into
/// the list's scratch buffer in one pass, and the draws that follow read
/// their record there with no pass of ours and no barrier (the scratch
/// buffer stays readable as arguments until the next clamp), until one of
/// these: a compute
/// dispatch, a direct draw, an indirect call with a count buffer or more
/// than one record, a draw whose shaders can store to buffers, a record
/// outside the window, another host list.
///
/// The step is the one the title is seen to take, not the stride its
/// command signature names: it draws one record a call, for which the
/// stride means nothing, and the title names 12 bytes (the three
/// words of a mesh dispatch) for records it keeps 32 bytes apart (2,173 of
/// a frame's 3,349 mesh records in run 87's listed frame; 283 are 16
/// apart, which ends a window). Walked by the named stride the window
/// never opened: run 87, with the switch, still clamped 5,068 records a
/// frame one at a time.
///
/// What it costs the guard against garbage records: nothing against a
/// hang (every record is bounded as before and charged to the list's
/// budget as before), but the budget is charged when a window is clamped,
/// so also for records of the window's tail that are never drawn. Those
/// hold garbage in this title (slots of all ones: run 93 spent lists'
/// budgets on them and emptied the draws after), so in a window a record
/// that asks for more than can run is left empty and charges nothing
/// (`crate::indirect::bound_ahead`); a tail record that looks real is
/// charged what it asks, a few thousand of 2^27. And arguments the title's CPU side changes are seen as
/// before, at the next submission.
fn windows() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_INDIRECT_WINDOW").is_some_and(|v| v == "1"))
}

/// Whether indirect executions of one record are clamped in batches
/// (`crate::indirect::batch`; `VICTORY_INDIRECT_BATCH=0`: each on its own,
/// or in windows ([`windows`])).
///
/// A frame of gameplay has 4,809 indirect executions (a capture: 3,523 mesh
/// draws, 948 dispatches, 338 draws), and with the windows still 2,355
/// clamps: each a dispatch between two full waits, with the scratch buffer
/// moved twice. The replayed frame's 84.6 ms are 75.3 ms with the clamps in
/// 133 passes, and 77.7 ms in the 980 of this.
///
/// A batch is opened by the first execution after a point where arguments
/// may have changed, and all executions up to the next such point read
/// theirs from it, each exactly the record it asks for (windows guess which
/// are next, and clamp what they do not know). Arguments in buffers change
/// by dispatches and by draws whose shaders store to buffers; those end the
/// batch, so the record an execution reads is clamped after all that was
/// recorded before it, and the pass waits for all of it, exactly as the
/// clamp of its own did. Between two executions of a batch is no wait of
/// ours: there is nothing between them to wait for but draws that store to
/// no buffer.
///
/// `VICTORY_INDIRECT_BATCH=2`: a dispatch does not end the batch before the
/// title waits for it (a barrier, or a pipeline sync) or draws: what a
/// dispatch writes is not there for a later command without a wait, and
/// dispatches the title runs side by side (its tile classes, up to 92 at a
/// time) are not held up by waits of ours. Off: whether the title has ways
/// to wait that do not pass through its lists' methods is not known.
fn batches() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_INDIRECT_BATCH").as_deref() {
        Ok("0") => 0,
        Ok("2") => 2,
        _ => 1,
    })
}

/// The records clamped by the pass opened last ([`batches`]).
struct Batch {
    table: crate::indirect::batch::Table,
    scratch: ID3D12Resource,
    /// Dispatches since, which may have written arguments
    /// (`VICTORY_INDIRECT_BATCH=2`).
    wrote: bool,
}

/// The host copies arguments were read from last: what a batch opens with,
/// as the executions after the first may read theirs from another one.
static ARGUMENT_COPIES: std::sync::Mutex<Vec<std::sync::Weak<crate::shadow::Shadow>>> = std::sync::Mutex::new(Vec::new());

/// [`ARGUMENT_COPIES`] that live, and `first` put in front of them.
fn argument_copies(first: &std::sync::Arc<crate::shadow::Shadow>) -> Vec<(u64, ID3D12Resource)> {
    let mut copies = ARGUMENT_COPIES.lock().unwrap_or_else(|e| e.into_inner());
    let live: Vec<_> = copies.iter().filter_map(std::sync::Weak::upgrade).filter(|s| s.id() != first.id()).collect();
    *copies = std::iter::once(first)
        .chain(&live)
        .take(crate::indirect::batch::SOURCES)
        .map(std::sync::Arc::downgrade)
        .collect();
    live.iter().map(|s| (s.id(), s.buffer.clone())).collect()
}

/// What one title list has set, and what its host list was last given.
/// (`VICTORY_BIND_FILTER=1`, default off)
/// Root arguments a draw would give the host list again unchanged
/// are left out. D3D12 keeps root arguments from one draw to the next until a
/// root signature is set; the layer sets the root signature only when it changes
/// (`State::host_roots`, zeroed by every pass of ours that binds its own and
/// by `replay`), and this record is cleared with it. Fox's `BIND_CACHE`
/// covers targets and pipelines only. Counted in "bind filter: root
/// arguments given N, left out M" with the copystat lines.
pub(crate) fn bind_filter() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_BIND_FILTER").is_some_and(|v| v == "1"))
}

/// (`VICTORY_BIND_FILTER`) Since the start: root arguments given, left out.
pub(crate) static FILTERED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Counts one root argument given or left out; a line every 2^20 of them.
fn filtered(same: bool) {
    let n = FILTERED[usize::from(same)].fetch_add(1, Ordering::Relaxed) + 1;
    if !same && n.is_multiple_of(1 << 20) {
        tracing::info!(
            "bind filter (VICTORY_BIND_FILTER=1), since the start: root arguments given {}, left out as unchanged {}",
            n,
            FILTERED[1].load(Ordering::Relaxed)
        );
    }
}

/// (`VICTORY_BIND_FILTER`) A root argument as last given to the host list.
#[derive(Debug, Clone, PartialEq, Default)]
enum GivenRoot {
    #[default]
    None,
    /// Root constants, all the parameter's words.
    Words(Vec<u32>),
    /// A root view: constant buffer 0, shader resource 1; its GPU address.
    View(u8, u64),
    /// A descriptor table's first host descriptor.
    Table(u64),
}

#[derive(Default)]
pub(crate) struct State {
    pipeline: usize,
    /// View heap, sampler heap.
    heaps: [usize; 2],
    heap_binding: u64,
    graphics: Vec<Root>,
    compute: Vec<Root>,
    vertex: [VertexView; 32],
    index: IndexView,
    /// Bound render target and depth resources, for their host states.
    targets: Vec<usize>,
    depth: usize,
    /// The host state the bound depth view needs ([`depth_state`]).
    depth_state: u32,
    /// The title's primitive topology (the host's may differ).
    topology: u32,
    /// What the title set that goes straight onto the host list, kept for
    /// the host list that continues this one after a cut ([`State::replay`]):
    /// whether a topology was set, the render target and depth handles, the
    /// viewports, the scissors, the blend factor and the stencil reference.
    topology_set: bool,
    target_handles: Vec<u64>,
    depth_handle: u64,
    targets_set: bool,
    /// (V1 visual fixes) The formats of the views [`State::set_targets`]
    /// bound on the host list: a draw's pipeline is one for them
    /// (`crate::pipeline::host_pipeline_for`).
    target_formats: crate::pipeline::host::TargetFormats,
    /// The render target views and the depth view the host list has, once
    /// it has any ([`State::set_targets`]): per view the host texture (0:
    /// a null view) and what its descriptor says.
    host_targets: Option<(Vec<TargetKey>, Option<TargetKey>)>,
    viewports: Vec<D3D12_VIEWPORT>,
    scissors: Vec<RECT>,
    blend: Option<[f32; 4]>,
    stencil: Option<u32>,
    depth_bounds: Option<[f32; 2]>,
    /// The indirect records clamped last, if later draws may still read
    /// them ([`windows`]).
    window: Option<Window>,
    /// The records clamped in a batch, if later executions may still read
    /// them ([`batches`]).
    batch: Option<Batch>,
    /// The user data bound last, of the last stage that has some (for the
    /// report of a removed device, `crate::host::indirects`).
    #[cfg(feature = "diagnostics")]
    user: Vec<u32>,
    /// The tables the last bind made afresh for a program the stand-in for
    /// the indirect light follows (`crate::ambient`): root parameter, bytes
    /// into the view heap.
    ambient_tables: Vec<(u8, u32)>,
    /// What the host list has: pipeline, root signature, heaps.
    host_pipeline: usize,
    /// Graphics, compute.
    host_roots: [usize; 2],
    /// (`VICTORY_BIND_FILTER`) Root arguments as last given to
    /// the host list, graphics and compute, by parameter.
    given: [Vec<GivenRoot>; 2],
    host_heaps: [usize; 2],
    host_heaps_set: bool,
    /// (`VICTORY_SAME_HOST_HEAPS=1`) The host heaps (view, sampler) the list has while
    /// `host_heaps_set`: another title heap that comes to the same host heaps leaves the list
    /// as it is ([`same_host_heaps`]).
    host_heap_objs: [usize; 2],
    /// Tables made afresh in this list: (table, slot count, contents) → first
    /// dynamic slot.
    fresh_tables: std::collections::HashMap<(u64, u32, u64), FreshTable, std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// Complete snapshots reusable at another title address in this list part.
    bind_tables: Option<Box<[Option<CachedBindTable>; BIND_CACHE_SIZE]>>,
    /// The host lists of the title's list so far after the first (cuts at
    /// waits for memory values, [`State::replay`]).
    part: u32,
    /// The dynamic slots the list holds: title heap, that heap's identity
    /// (`HostHeap::id`), first, count; given back when the list has run, is
    /// reset or released.
    dynamic: Vec<(usize, u64, u32, u32)>,
    /// Root SRVs bound as one-view tables in this list: (title heap, title
    /// address; 0 for none) → dynamic slot, and the host copy the slot
    /// shows: later draws of the list bring that one up to date, whatever
    /// copy the address would find by then (`shadow.rs` `tails`).
    root_srv_slots: std::collections::HashMap<(usize, u64), RootSlot>,
    /// Root UAVs bound as one-view tables in this list, likewise.
    root_uav_slots: std::collections::HashMap<(usize, u64), RootSlot>,
    /// The list ran and its dynamic slots were given back.
    tables_gone: bool,
    /// This recording, for [`crate::descriptor::host::HostHeap::make_listed`]
    /// (0: it has none yet).
    recording: u64,
    /// (Fox T, `VICTORY_BIND_SAME`) What the last whole bind was made from,
    /// and the tested-depth answer it left ([`BindKey`]).
    last_bind: Option<(BindKey, (usize, bool))>,
    /// (Fox T, `VICTORY_TABLE_MEMO`) Table entries made readable in this
    /// list, by what they are: the epoch the list had after it, and whether it
    /// read the depth target the draw tests ([`State::entry_begin`]).
    entry_memo: std::collections::HashMap<EntryKey, (u64, bool, Seen), std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    entry_generation: u64,
    /// (Fox T, `VICTORY_TABLE_MEMO`) Root views brought up to date in this
    /// list: (address, kind) -> (epoch after, host address).
    view_memo: std::collections::HashMap<(u64, u8), (u64, Option<u64>), std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// (Fox draw-cost, `VICTORY_READY_BY_VIEW`) Views made readable in this
    /// list: key -> (epoch after, tested depth read, copy seen).
    ready_memo: std::collections::HashMap<ViewKey, (u64, bool, Seen), std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// (Fox T, diagnostics) New tables' (slot count, descriptors' hash) in this list.
    #[cfg(feature = "diagnostics")]
    fresh_contents: std::collections::HashSet<(u32, u64)>,
    /// (Fox draw-cost, meter) New tables' "rest" (slot count, the records of
    /// every slot but constant buffer views, and where those are) in this
    /// list: the epoch it was first seen at.
    #[cfg(feature = "diagnostics")]
    rest_seen: std::collections::HashMap<(u32, u64), u64, std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// (Fox draw-cost, meter) The last new table's rest by root slot.
    #[cfg(feature = "diagnostics")]
    rest_last: std::collections::HashMap<u8, (u32, u64), std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// (Fox T, `VICTORY_LIST_BATCH`) Reused for each new table's copies.
    copy_batch: crate::descriptor::host::CopyBatch,
}

/// (Fox T, `VICTORY_TABLE_MEMO`) A table entry as [`readable`] takes it: the
/// descriptor's address and its 32 bytes in title memory, how the shader
/// reads it, whether the shader stores, the depth target the draw tests,
/// and (in fast mode) whether the title slot itself was mirrored.
type EntryKey = (u64, [u64; 4], ResourceType, bool, usize, bool);
type EntryValue = (u64, bool, Seen);
type CachedEntry = (u64, EntryKey, EntryValue);
type HeapLookup = ((u64, u64), Option<usize>);

const ENTRY_CACHE_SIZE: usize = 512;
thread_local! {
    static SAME_ENTRIES: std::cell::RefCell<Vec<Option<CachedEntry>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static LAST_HEAPS: std::cell::Cell<[Option<HeapLookup>; 2]> = const { std::cell::Cell::new([None; 2]) };
}

fn entry_cache_index(key: &EntryKey) -> usize {
    let kind = match key.2 {
        ResourceType::Srv => 0,
        ResourceType::Sampler => 1,
        ResourceType::Cbv => 2,
        ResourceType::Uav => 3,
        ResourceType::Other(n) => 4 + u64::from(n),
    };
    ((key.0 >> 5) ^ (key.0 >> 14) ^ (kind * 131)) as usize & (ENTRY_CACHE_SIZE - 1)
}

fn tables_fast() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_TABLES_FAST").is_some_and(|v| v == "1"))
}

fn next_heap_binding() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn next_entry_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// (Fox draw-cost, `VICTORY_READY_BY_VIEW`) A view as [`readable`] takes it,
/// by what it is (whatever record or table slot holds it): the view, how it
/// is read, whether the shader stores, the depth target the draw tests.
type ViewKey = (crate::descriptor::View, ResourceType, bool, usize);

/// What [`State::view_begin`] says.
enum ViewMemo {
    Off,
    Skip,
    Do { key: ViewKey, hit: bool, epoch: u64, steps: usize, depth_before: (usize, bool), depth_hit: bool },
}

/// (Fox draw-cost) `VICTORY_READY_BY_VIEW=1` (default off): what
/// [`readable`] does for a view (refreshes, texture states, uploads,
/// twins) is done once per list while nothing changes in it (its epoch), by
/// the view itself: a new table's slot (a table made afresh for each draw
/// has a new place every time, which the table memo keys by) of the same
/// view read the same way is not made readable again. The same rule as
/// `VICTORY_TABLE_MEMO` (every change of the list bumps the epoch; a texture
/// whose host copy was made again is another entry). `=2` (verify): hits
/// are done whole anyway and counted when they changed anything (must be 0).
pub(crate) fn ready_by_view() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_READY_BY_VIEW").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("2" | "verify") => 2,
        _ => 0,
    })
}

/// (`VICTORY_READY_BY_VIEW`) A remembered view's copy as it was (`Seen`).
fn view_copy_stands(seen: Seen, view: &crate::descriptor::View) -> bool {
    match seen {
        Seen::Nothing => true,
        Seen::Texture(r, copy) => copy_of(r) == copy,
        Seen::Placed(r, copy) => {
            matches!(
                crate::descriptor::host::placed_texture(view),
                Some(crate::descriptor::View::Shader(p, _) | crate::descriptor::View::Unordered(p, _, _)) if p == r
            ) && copy_of(r) == copy
        }
    }
}

/// What [`State::entry_begin`] says: skip the entry, or do it (and tell
/// [`State::entry_end`]).
enum EntryMemo {
    Off,
    Skip,
    Do { key: EntryKey, hit: bool, epoch: u64, steps: usize, depth_before: (usize, bool), depth_hit: bool },
}

/// (`VICTORY_TABLE_MEMO`) What a remembered entry's work depended on beyond
/// the list: nothing (a buffer: its refresh is the list's); a texture and its
/// host copy as it was (another copy, made since, is another entry: its first
/// use in the list registers it, `HostList::transition`); or a texture placed
/// in memory, found by the view's memory (`placed_texture`), and its copy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Seen {
    Nothing,
    Texture(usize, usize),
    Placed(usize, usize),
}

fn copy_of(r: usize) -> usize {
    crate::resource::made_copy(r as This).map_or(0, |c| std::sync::Arc::as_ptr(&c) as usize)
}

/// What an entry of `view` is remembered with ([`Seen`]); `None`: not at all.
fn memo_copy(view: &crate::descriptor::View) -> Option<Seen> {
    use crate::descriptor::View;
    let texture = |r: usize| -> Option<(usize, usize)> {
        if crate::resource::buffer_bytes(r as This).is_some() { None } else { Some((r, copy_of(r))) }
    };
    // A view in another format over a texture the card writes: its texels
    // are copied in when the source was written since the last copy
    // (`crate::texture::alias`), which no change of the list's says.
    let aliased = |r: usize| crate::resource::alias_of(r as This).is_some();
    if let View::Shader(r, _) | View::Unordered(r, _, _) = view
        && aliased(*r)
    {
        return None;
    }
    if let View::Placed(..) = view
        && let Some(View::Shader(r, _) | View::Unordered(r, _, _)) = crate::descriptor::host::placed_texture(view)
        && aliased(r)
    {
        return None;
    }
    match view {
        View::Shader(r, _) | View::Unordered(r, _, _) => Some(texture(*r).map_or(Seen::Nothing, |(r, c)| Seen::Texture(r, c))),
        View::Constant(..) => Some(Seen::Nothing),
        View::Placed(..) => match crate::descriptor::host::placed_texture(view) {
            Some(View::Shader(r, _) | View::Unordered(r, _, _)) => Some(texture(r).map_or(Seen::Nothing, |(r, c)| Seen::Placed(r, c))),
            Some(_) => None,
            // A buffer in memory (its refresh is the list's), or unordered
            // access to memory, which `readable` brings nothing for.
            None => Some(Seen::Nothing),
        },
        _ => None,
    }
}

/// Whether what a remembered entry at `handle` saw still stands.
fn copy_stands(seen: Seen, handle: u64) -> bool {
    match seen {
        Seen::Nothing => true,
        Seen::Texture(r, copy) => copy_of(r) == copy,
        Seen::Placed(r, copy) => crate::descriptor::view(handle).is_some_and(|view| {
            matches!(
                crate::descriptor::host::placed_texture(&view),
                Some(crate::descriptor::View::Shader(p, _) | crate::descriptor::View::Unordered(p, _, _)) if p == r
            ) && copy_of(r) == copy
        }),
    }
}

/// `VICTORY_TABLE_MEMO_SLOTS=1` (with `VICTORY_TABLE_MEMO`): the memo also for
/// the slots of tables made afresh (listed views not known ready, views made
/// from the title's).
fn table_memo_slots() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    tables_fast()
        || (table_memo() != 0
            && *ON.get_or_init(|| {
                victory_core::env::var_os("VICTORY_TABLE_MEMO_SLOTS").is_some_and(|v| v == "1")
            }))
}

/// `VICTORY_TABLE_MEMO`: 0 off (default), 1 on, 2 verify (memo hits are done
/// whole anyway; any that changed something is counted, which must be none).
fn table_memo() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_TABLE_MEMO").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

/// (`VICTORY_TABLE_MEMO`) Entries looked at, hits; verify: hits whose whole
/// path changed the epoch, queued steps, read the tested depth otherwise;
/// root views looked at, hits; verify: hits whose whole path changed the
/// epoch or queued steps or gave another address.
static MEMO: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];

thread_local! {
    static MEMO_LOCAL: std::cell::RefCell<([u64; 13], u32)> = const { std::cell::RefCell::new(([0; 13], 0)) };
}

fn memo_count(i: usize) {
    MEMO_LOCAL.with_borrow_mut(|(c, n)| {
        c[i] += 1;
        *n += 1;
        if *n >= 4096 {
            *n = 0;
            for (k, v) in c.iter_mut().enumerate() {
                MEMO[k].fetch_add(std::mem::take(v), Ordering::Relaxed);
            }
        }
    });
}

/// For the frame lines.
pub(crate) fn table_memo_line(frames: f64) {
    if table_memo() == 0 && !tables_fast() {
        return;
    }
    let v: [u64; 13] = std::array::from_fn(|i| MEMO[i].swap(0, Ordering::Relaxed));
    let f = frames.max(1.0);
    tracing::info!(
        "table memo (VICTORY_TABLE_MEMO={}, VICTORY_TABLES_FAST={}) per frame: table entries {:.0}, of them done earlier in the list with nothing changed since {:.0} ({:.1} %); \
         root views {:.0}, hits {:.0} ({:.1} %); verify, hits the whole path changed something on: entries epoch {:.1}, steps {:.1}, tested depth {:.1}; \
         root views epoch or steps {:.1}, address {:.1} (all must be 0); entry misses: first in the list {:.0}, epoch changed {:.0},          host copy changed {:.0}, not to be remembered {:.0}",
        match table_memo() {
            2 => "verify",
            1 => "1",
            _ => "0",
        },
        u8::from(tables_fast()),
        v[0] as f64 / f,
        v[1] as f64 / f,
        100.0 * v[1] as f64 / v[0].max(1) as f64,
        v[5] as f64 / f,
        v[6] as f64 / f,
        100.0 * v[6] as f64 / v[5].max(1) as f64,
        v[2] as f64 / f,
        v[3] as f64 / f,
        v[4] as f64 / f,
        v[7] as f64 / f,
        v[8] as f64 / f,
        v[9] as f64 / f,
        v[10] as f64 / f,
        v[11] as f64 / f,
        v[12] as f64 / f,
    );
}

/// (Fox T, `VICTORY_BIND_SAME`) What a bind's work depends on, beyond the
/// list's epoch: the same key twice in a row with the same epoch means the
/// second bind would record nothing (the host list has the pipeline, root
/// signature, heaps and root arguments; every texture and buffer it would
/// bring up to date was brought up to date in this list, and nothing changed
/// since: each change bumps the epoch, `HostList::changed_something`; a
/// refresh of a range already refreshed in the list is no step, until a step
/// writes title memory, which bumps the epoch too).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct BindKey {
    epoch: u64,
    pso: usize,
    compute: bool,
    heaps: [usize; 2],
    depth: usize,
    depth_state: u32,
    /// The title's root arguments of this kind, and the bytes of every
    /// descriptor the stages' tables name.
    roots: u64,
    descriptors: u64,
}

/// `VICTORY_BIND_SAME`: 0 off (default), 1 on, 2 verify (the whole bind runs
/// anyway; what it changed on a would-be hit is counted, which must be none).
fn bind_same() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_BIND_SAME").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

/// (`VICTORY_BIND_SAME`) Binds looked at, hits; hits the whole bind changed
/// something on (verify): epoch, deferred steps, dynamic tables, root
/// arguments; binds of pipelines never cached. Per thread, summed at the line.
#[derive(Default)]
struct SameCounts([u64; 8]);

static BIND_SAME: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

impl Drop for SameCounts {
    fn drop(&mut self) {
        for (i, &n) in self.0.iter().enumerate() {
            BIND_SAME[i].fetch_add(n, Ordering::Relaxed);
        }
    }
}

thread_local! {
    /// (`VICTORY_BIND_SAME=verify`) Root arguments a bind gave that differ
    /// from what the host list held.
    static ROOT_DIFFS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Counts of this thread, flushed into [`BIND_SAME`] every 1024 binds.
    static SAME: std::cell::RefCell<(SameCounts, u32)> = std::cell::RefCell::new((SameCounts::default(), 0));
}

fn same_count(i: usize) {
    SAME.with_borrow_mut(|(c, n)| {
        c.0[i] += 1;
        if i == 0 {
            *n += 1;
            if *n >= 1024 {
                *n = 0;
                for (k, v) in c.0.iter_mut().enumerate() {
                    BIND_SAME[k].fetch_add(std::mem::take(v), Ordering::Relaxed);
                }
            }
        }
    });
}

/// For the frame lines.
pub(crate) fn bind_same_line(frames: f64) {
    if bind_same() == 0 {
        return;
    }
    let v: [u64; 8] = std::array::from_fn(|i| BIND_SAME[i].swap(0, Ordering::Relaxed));
    let f = frames.max(1.0);
    tracing::info!(
        "same binds (VICTORY_BIND_SAME={}) per frame: {:.0} binds looked at, {:.0} hits ({:.1} %), {:.0} of pipelines never cached; \
         verify, hits the whole bind changed something on: epoch {:.1}, deferred steps {:.1}, dynamic tables {:.1}, root arguments {:.1} (all must be 0)",
        if bind_same() == 2 { "verify" } else { "1" },
        v[0] as f64 / f,
        v[1] as f64 / f,
        100.0 * v[1] as f64 / v[0].max(1) as f64,
        v[6] as f64 / f,
        v[2] as f64 / f,
        v[3] as f64 / f,
        v[4] as f64 / f,
        v[5] as f64 / f,
    );
}

/// (Fox T, diagnostics, `VICTORY_LIST_CALLS=1`) `State::tables` in parts, all
/// recording threads: 0 groups (needs_snapshot, halves); 1 direct entries; 2
/// fresh tables already made in the list, taken whole; 3 fresh tables already
/// made, their entries made readable again; 4 a table's key (its descriptors'
/// bytes hashed) and a new table's slots found; 5 a new table's slots made
/// (views copied or made, entries made readable); 6 the rest. Counts: calls,
/// direct entries, fresh tables taken whole, made readable again, new tables,
/// their slots, of those copied from a view made before in the list
/// (`make_listed`), new tables with the same descriptors as one made before
/// in the list at another address.
#[cfg(feature = "diagnostics")]
const TS_PARTS: usize = 11;
#[cfg(feature = "diagnostics")]
const TS_COUNTS: usize = 8;
#[cfg(feature = "diagnostics")]
static TS: [AtomicU64; TS_PARTS + TS_COUNTS] = [const { AtomicU64::new(0) }; TS_PARTS + TS_COUNTS];

#[cfg(feature = "diagnostics")]
thread_local! {
    static TS_LOCAL: std::cell::RefCell<([u64; TS_PARTS + TS_COUNTS], u32)> =
        const { std::cell::RefCell::new(([0; TS_PARTS + TS_COUNTS], 0)) };
}

#[cfg(feature = "diagnostics")]
struct TableSplit(Option<std::time::Instant>);

#[cfg(feature = "diagnostics")]
impl TableSplit {
    fn begin() -> Self {
        if !crate::copystep::list_meter() {
            return TableSplit(None);
        }
        TableSplit::count(0);
        TableSplit(Some(std::time::Instant::now()))
    }
    fn lap(&mut self, part: usize) {
        let Some(was) = self.0 else { return };
        let now = std::time::Instant::now();
        let ns = (now - was).as_nanos() as u64;
        TS_LOCAL.with_borrow_mut(|(v, _)| v[part] += ns);
        self.0 = Some(now);
    }
    fn count(i: usize) {
        if !crate::copystep::list_meter() {
            return;
        }
        TS_LOCAL.with_borrow_mut(|(v, n)| {
            v[TS_PARTS + i] += 1;
            if i == 0 {
                *n += 1;
                if *n >= 256 {
                    *n = 0;
                    for (k, x) in v.iter_mut().enumerate() {
                        TS[k].fetch_add(std::mem::take(x), Ordering::Relaxed);
                    }
                }
            }
        });
    }
}
/// `VICTORY_CUT_TABLES=1` (default off; from AnyXboxX a4f706a): a list cut
/// at a wait for a memory value makes its tables again in the part after
/// the cut instead of taking those made before it, whose constant views are
/// in the earlier part's scratch memory ([`State::replay`]).
fn cut_tables() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var("VICTORY_CUT_TABLES").is_ok_and(|v| v.trim() == "1"))
}

/// Cuts replayed, tables made before a cut taken again after it, tables
/// let go at cuts (`VICTORY_CUT_TABLES=1`).
static CUT_TABLES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// For the frame-rate line: [`CUT_TABLES`].
pub(crate) fn cut_tables_line(frames: f64) {
    let f = frames.max(1.0);
    let c: [f64; 3] = std::array::from_fn(|i| CUT_TABLES[i].swap(0, Ordering::Relaxed) as f64 / f);
    tracing::info!(
        "lists cut at waits per frame: {:.1} cuts, {:.1} tables made before a cut taken again after it, {:.1} let go at cuts          (VICTORY_CUT_TABLES={})",
        c[0],
        c[1],
        c[2],
        u8::from(cut_tables()),
    );
}


/// For the frame lines.
#[cfg(feature = "diagnostics")]
pub(crate) fn tables_line(frames: f64) {
    if !crate::copystep::list_meter() {
        return;
    }
    let v: [u64; TS_PARTS + TS_COUNTS] = std::array::from_fn(|i| TS[i].swap(0, Ordering::Relaxed));
    let f = frames.max(1.0);
    let calls = v[TS_PARTS].max(1) as f64;
    const NAMES: [&str; TS_PARTS] = [
        "groups (needs_snapshot, halves)",
        "direct entries",
        "fresh tables taken whole",
        "fresh tables made readable again",
        "keys hashed and new tables' slots found",
        "the meter's own work (cross-frame sets, named counts; not in a run without the meter)",
        "the rest",
        "new slots: a view made before found and copied (make_listed)",
        "new slots: made readable (or known ready)",
        "new slots: slot notes (tabled, mirror_after, note_listed)",
        "new slots: made from the title's view (make_at, constants, nulls)",
    ];
    let parts: Vec<String> = (0..TS_PARTS)
        .map(|i| format!("{} {:.2} ms ({:.2} us a call)", NAMES[i], v[i] as f64 / 1e6 / f, v[i] as f64 / 1e3 / calls))
        .collect();
    let c = |i: usize| v[TS_PARTS + i] as f64 / f;
    tracing::info!(
        "descriptor tables per frame, all recording threads (VICTORY_LIST_CALLS): {:.0} calls; {}; counts per frame: direct entries {:.0}, \
         fresh tables taken whole {:.0}, made readable again {:.0}, new tables {:.0} with {:.0} slots ({:.0} copied from a view made before in the list), \
         new tables with the same descriptors as one made before at another address {:.0}",
        calls / f,
        parts.join(", "),
        c(1),
        c(2),
        c(3),
        c(4),
        c(5),
        c(6),
        c(7),
    );
    if crate::descriptor::host::list_batch() {
        let copied = crate::descriptor::host::LIST_BATCHED.swap(0, Ordering::Relaxed) as f64 / f;
        let calls = crate::descriptor::host::LIST_FLUSHES.swap(0, Ordering::Relaxed) as f64 / f;
        tracing::info!("new tables' copied slots (VICTORY_LIST_BATCH=1) per frame: {copied:.0} descriptors in {calls:.0} CopyDescriptors calls");
    }
}

/// (Fox draw-cost) `VICTORY_CONST_DEDUP=1` (default off): a table constant
/// view of the same title range as an earlier one in the list, with no title
/// write recorded in the list between them, shows the earlier one's scratch
/// (`HostList::table_constants`): no second scratch, no second fill at
/// submission. `=2` verify: filled as without the switch, and a step checks
/// at submission that the earlier fill equals title memory there.
pub(crate) fn const_dedup() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_CONST_DEDUP").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("2" | "verify") => 2,
        _ => 0,
    })
}

/// `VICTORY_LIST_ALIAS_EXACT=1` (default off): views of new tables known
/// ready in the list (`make_listed`'s `ready`) are made readable again when
/// they show an aliased texture ([`aliased_view`]).
fn list_alias_exact() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_LIST_ALIAS_EXACT").is_some_and(|v| v == "1"))
}

/// (`VICTORY_LIST_ALIAS_EXACT`) Ready skips refused for an aliased texture,
/// and of them those whose readable() did something (the copy was due).
static LIST_ALIAS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether `view` (directly or placed in memory) shows a texture read through
/// an alias copy (`crate::texture::alias`).
fn aliased_view(view: &View) -> bool {
    let resource = match view {
        View::Shader(r, _) => Some(*r),
        View::Placed(..) => match crate::descriptor::host::placed_texture(view) {
            Some(View::Shader(r, _)) => Some(r),
            _ => None,
        },
        _ => None,
    };
    resource.is_some_and(|r| crate::resource::alias_of(r as This).is_some())
}

/// The texture an aliased view shows, for the log: size, format.
fn alias_label(view: &View) -> String {
    let resource = match view {
        View::Shader(r, _) => Some(*r),
        View::Placed(..) => match crate::descriptor::host::placed_texture(view) {
            Some(View::Shader(r, _)) => Some(r),
            _ => None,
        },
        _ => None,
    };
    match resource.and_then(|r| crate::resource::host_resource(r as This)) {
        Some(t) => {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!("{}x{}x{} format {} levels {}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.MipLevels)
        }
        None => "(no host texture)".into(),
    }
}

/// For the frame lines.
pub(crate) fn list_alias_line(frames: f64) {
    if !list_alias_exact() {
        return;
    }
    let f = frames.max(1.0);
    let [a, b] = [0, 1].map(|i| LIST_ALIAS[i].swap(0, Ordering::Relaxed) as f64 / f);
    tracing::info!(
        "aliased views of new tables (VICTORY_LIST_ALIAS_EXACT=1) per frame: {a:.1} taken as ready made readable again, {b:.1} of them had their copy redone (a stale read without the switch)"
    );
}

/// (Fox T, `VICTORY_PROBE_RAYS`) Binds of programs with node tests that were
/// told the structures are empty.
pub(crate) static PROBE_EMPTY: AtomicU64 = AtomicU64::new(0);

/// (Fox T, diagnostics, `VICTORY_LIST_CALLS=1`) New tables against those of
/// the frame before, all recording threads: tables, slots; tables whose
/// descriptor records (the records' words: view index and generation) were a
/// table's of the frame before, and their slots; tables whose views (what the
/// records describe, whatever their index) were, and their slots; tables at
/// the same address with as many slots.
#[cfg(feature = "diagnostics")]
static CROSS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct CrossFrame {
    frame: u64,
    records: [std::collections::HashSet<(u32, u64)>; 2],
    views: [std::collections::HashSet<(u32, u64)>; 2],
    places: [std::collections::HashSet<(u64, u32)>; 2],
}

#[cfg(feature = "diagnostics")]
static CROSS_SETS: std::sync::Mutex<Option<CrossFrame>> = std::sync::Mutex::new(None);

/// What a view describes, hashed (whatever record holds it).
#[cfg(feature = "diagnostics")]
fn view_hash(h: &mut u64, view: Option<&View>) {
    let Some(view) = view else {
        mix(h, 0);
        return;
    };
    let words: Vec<u64> = match view {
        View::Constant(a, s) => vec![1, *a, u64::from(*s)],
        View::Shader(r, d) => std::iter::once(2).chain([*r as u64]).chain(d.iter().flatten().map(|&w| u64::from(w))).collect(),
        View::Unordered(r, c, d) => std::iter::once(3).chain([*r as u64, *c as u64]).chain(d.iter().flatten().map(|&w| u64::from(w))).collect(),
        View::Sampler(w) => std::iter::once(4).chain(w.iter().map(|&w| u64::from(w))).collect(),
        View::ConsoleSampler(w) => std::iter::once(5).chain(w.iter().map(|&w| u64::from(w))).collect(),
        View::Placed(u, a, b) => std::iter::once(6 + u64::from(*u)).chain(a.iter().chain(b.iter()).map(|&w| u64::from(w))).collect(),
    };
    words.into_iter().for_each(|w| mix(h, w));
}

/// A new table (at `table`, `n` slots, its records hashed `records`) made.
#[cfg(feature = "diagnostics")]
fn cross_frame_seen(table: u64, n: u32, records: u64) {
    let mut views = 0xcbf2_9ce4_8422_2325u64;
    for k in 0..n {
        view_hash(&mut views, crate::descriptor::view(table + u64::from(k) * 32).as_ref());
    }
    let frame = crate::frame::current();
    let mut sets = CROSS_SETS.lock().unwrap_or_else(|e| e.into_inner());
    let s = sets.get_or_insert_with(CrossFrame::default);
    if s.frame != frame {
        s.frame = frame;
        for set in [&mut s.records, &mut s.views] {
            set[0] = std::mem::take(&mut set[1]);
        }
        s.places[0] = std::mem::take(&mut s.places[1]);
    }
    let n64 = u64::from(n);
    CROSS[0].fetch_add(1, Ordering::Relaxed);
    CROSS[1].fetch_add(n64, Ordering::Relaxed);
    if s.records[0].contains(&(n, records)) {
        CROSS[2].fetch_add(1, Ordering::Relaxed);
        CROSS[3].fetch_add(n64, Ordering::Relaxed);
    }
    if s.views[0].contains(&(n, views)) {
        CROSS[4].fetch_add(1, Ordering::Relaxed);
        CROSS[5].fetch_add(n64, Ordering::Relaxed);
    }
    if s.places[0].contains(&(table, n)) {
        CROSS[6].fetch_add(1, Ordering::Relaxed);
        CROSS[7].fetch_add(n64, Ordering::Relaxed);
    }
    s.records[1].insert((n, records));
    s.views[1].insert((n, views));
    s.places[1].insert((table, n));
}

/// (Fox T, diagnostics) New tables without and with slots picked by a root
/// constant: tables, slots built, slots the program names.
#[cfg(feature = "diagnostics")]
static NAMED: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// For the frame lines.
#[cfg(feature = "diagnostics")]
pub(crate) fn cross_frame_line(frames: f64) {
    if !crate::copystep::list_meter() {
        return;
    }
    {
        let v: [u64; 6] = std::array::from_fn(|i| NAMED[i].swap(0, Ordering::Relaxed));
        let f = frames.max(1.0);
        tracing::info!(
            "new tables' slots built vs named by the program per frame (VICTORY_LIST_CALLS): without picked slots {:.0} tables, {:.0} slots built, {:.0} named ({:.1} %);              with slots picked by a root constant {:.0} tables, {:.0} built, {:.0} named",
            v[0] as f64 / f,
            v[1] as f64 / f,
            v[2] as f64 / f,
            100.0 * v[2] as f64 / v[1].max(1) as f64,
            v[3] as f64 / f,
            v[4] as f64 / f,
            v[5] as f64 / f,
        );
    }
    let v: [u64; 8] = std::array::from_fn(|i| CROSS[i].swap(0, Ordering::Relaxed));
    if v[0] == 0 {
        return;
    }
    let f = frames.max(1.0);
    let pct = |a: u64, b: u64| 100.0 * a as f64 / b.max(1) as f64;
    tracing::info!(
        "new tables against the frame before (VICTORY_LIST_CALLS) per frame: {:.0} tables, {:.0} slots; the same records as a table of the frame before          {:.0} ({:.1} %, slots {:.1} %); the same views (whatever their records) {:.0} ({:.1} %, slots {:.1} %); at the same address with as many slots {:.0} ({:.1} %)",
        v[0] as f64 / f,
        v[1] as f64 / f,
        v[2] as f64 / f,
        pct(v[2], v[0]),
        pct(v[3], v[1]),
        v[4] as f64 / f,
        pct(v[4], v[0]),
        pct(v[5], v[1]),
        v[6] as f64 / f,
        pct(v[6], v[0]),
    );
}

/// `VICTORY_TABLE_NAMED_ONLY`: 0 off (default); 1 a new table's slots made
/// only where the program can read them ([`TableGroup::named`]), the others
/// left as they are (no shader reads them), and made when a later program of
/// the list that reuses the table reads them; 2 verify (every slot made as
/// before; what named-only would have made is kept and checked).
fn table_named_only() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_TABLE_NAMED_ONLY").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

/// The slots below `n` a program reads of `group`'s table; `None`: any.
fn named_need(group: &TableGroup, n: u32) -> Option<&[u32]> {
    let named = group.named.as_deref()?;
    Some(&named[..named.partition_point(|&k| k < n)])
}

fn bit(bits: &[u64], k: u32) -> bool {
    bits.get((k / 64) as usize).is_some_and(|w| w >> (k % 64) & 1 != 0)
}

fn set_bit(bits: &mut [u64], k: u32) {
    if let Some(w) = bits.get_mut((k / 64) as usize) {
        *w |= 1 << (k % 64);
    }
}

/// (`VICTORY_TABLE_NAMED_ONLY`) 0 slots left as they are (verify: would
/// be); 1 reused tables with slots added, 2 the slots; 3 verify: slots a
/// program names not ready (must be 0); 4 verify: slots the code reads past
/// the table (made by neither path); 5 verify: slots the code reads that its
/// used-resource list does not name; 6 new tables named-only applies to; 7
/// new tables.
static NAMED_ONLY: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

thread_local! {
    static NAMED_ONLY_LOCAL: std::cell::RefCell<([u64; 8], u32)> = const { std::cell::RefCell::new(([0; 8], 0)) };
}

fn named_count(i: usize, by: u64) {
    if table_named_only() == 0 {
        return;
    }
    NAMED_ONLY_LOCAL.with_borrow_mut(|(c, n)| {
        c[i] += by;
        *n += 1;
        if *n >= 2048 {
            *n = 0;
            for (k, v) in c.iter_mut().enumerate() {
                NAMED_ONLY[k].fetch_add(std::mem::take(v), Ordering::Relaxed);
            }
        }
    });
}

/// For the frame lines.
pub(crate) fn table_named_only_line(frames: f64) {
    if table_named_only() == 0 {
        return;
    }
    let v: [u64; 8] = std::array::from_fn(|i| NAMED_ONLY[i].swap(0, Ordering::Relaxed));
    let f = frames.max(1.0);
    tracing::info!(
        "named-only tables (VICTORY_TABLE_NAMED_ONLY={}) per frame: new tables {:.0}, of them named-only {:.0}; slots skipped {:.0}; \
         tables reused with slots added {:.1} ({:.1} slots); verify: slots a program names not ready {:.1} (must be 0), \
         slots the code reads past the table {:.1}, slots the code reads that its used list does not name {:.1}",
        if table_named_only() == 2 { "verify" } else { "1" },
        v[7] as f64 / f,
        v[6] as f64 / f,
        v[0] as f64 / f,
        v[1] as f64 / f,
        v[2] as f64 / f,
        v[3] as f64 / f,
        v[4] as f64 / f,
        v[5] as f64 / f,
    );
}

#[cfg(not(feature = "diagnostics"))]
struct TableSplit;

#[cfg(not(feature = "diagnostics"))]
impl TableSplit {
    fn begin() -> Self {
        TableSplit
    }
    #[allow(dead_code)]
    fn lap(&mut self, _: usize) {}
    #[allow(dead_code)]
    fn count(_: usize) {}
}

/// FNV-1a over 64-bit words.
fn mix(h: &mut u64, x: u64) {
    *h ^= x;
    *h = h.wrapping_mul(0x0000_0100_0000_01b3);
}

impl Drop for State {
    fn drop(&mut self) {
        for &(heap, id, first, n) in &self.dynamic {
            crate::descriptor::release_dynamic(heap, id, first, n);
        }
    }
}

impl State {
    /// The list's submission has run (submissions are waited for): the
    /// dynamic slots its tables were made in are given back, not kept
    /// until the title resets the list. A frame of the opening cutscene
    /// asks for 12,500 tables; held until the resets they ran the 131,072
    /// slots out, and up to 4,900 draws a frame went without their tables.
    /// shortcut: a list the title runs a second time without a reset then
    /// reads slots others may have taken (logged once).
    pub(crate) fn tables_done(&mut self) {
        if self.tables_gone && self.dynamic.is_empty() {
            return;
        }
        if self.tables_gone {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("a list ran again after its descriptor tables were given back"));
        }
        for (heap, id, first, n) in self.dynamic.drain(..) {
            crate::descriptor::release_dynamic(heap, id, first, n);
        }
        self.fresh_tables.clear();
        self.bind_tables = None;
        self.entry_memo.clear();
        self.entry_generation = 0;
        self.view_memo.clear();
        self.ready_memo.clear();
        #[cfg(feature = "diagnostics")]
        {
            self.fresh_contents.clear();
            self.rest_seen.clear();
            self.rest_last.clear();
        }
        self.recording = 0;
        self.root_srv_slots.clear();
        self.root_uav_slots.clear();
        self.tables_gone = true;
    }
}

/// An experiment on the title's scissor rectangles (`VICTORY_SCISSOR_TEST=full`):
/// they are all widened to the whole target. The title's room at
/// the start of the prologue lost its walls in five runs of seven, and in
/// those runs the player's body and the world outside were cut by one
/// rectangle around the window (run 85, frame 2046): one run with this on
/// says whether the walls are drawn and cut away by such a rectangle, or
/// not drawn at all. Off by default: a rectangle the title sets is part of
/// its picture.
fn scissor_test() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var("VICTORY_SCISSOR_TEST").as_deref() == Ok("full"))
}

/// An experiment on mesh draws (`VICTORY_MESH_TEST`): 1 for `skip` (none
/// is issued), 2 for `scissor` (each runs its shaders but rasterises one
/// pixel), 0 otherwise. It tells a card hung by a mesh shader from one hung
/// by what the shader's triangles cover.
fn mesh_test() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_MESH_TEST").as_deref() {
        Ok("skip") => 1,
        Ok("scissor") => 2,
        _ => 0,
    })
}

/// `VICTORY_MESH_TEST=keep:<hex digits>[:<hex digits>]`: only the mesh
/// draws whose mesh shader's hash ends in one of the first digits (and
/// whose digit before it is one of the second, if given) are issued: a
/// search for the shaders that stop the card.
fn mesh_kept(pipeline: usize) -> bool {
    static KEEP: std::sync::OnceLock<Option<(String, String)>> = std::sync::OnceLock::new();
    let Some((last, before)) = KEEP.get_or_init(|| {
        let value = victory_core::env::var("VICTORY_MESH_TEST").ok()?;
        let mut parts = value.strip_prefix("keep:")?.split(':');
        Some((parts.next()?.to_owned(), parts.next().unwrap_or("").to_owned()))
    }) else {
        return true;
    };
    let Some(p) = crate::pipeline::host_pipeline(pipeline as This) else {
        return true;
    };
    let Some(at) = p.name.find("mesh ") else {
        return true;
    };
    let hash = p.name[at + 5..].as_bytes();
    if hash.len() < 16 {
        return true;
    }
    last.as_bytes().contains(&hash[15]) && (before.is_empty() || before.as_bytes().contains(&hash[14]))
}

/// Draws recorded on the host GPU since the last frame line.
static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Draws run on the host so far.
pub(crate) fn drawn() -> u64 {
    DRAWN.load(Ordering::Relaxed)
}

/// The draws traced since the last present (diagnostics builds, with
/// debug logging for this module): logged when the frame comes out black.
#[cfg(feature = "diagnostics")]
static FRAME: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The draws traced since the last call.
#[cfg(feature = "diagnostics")]
pub(crate) fn take_frame() -> Vec<String> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The draws dropped since [`take_dropped`].
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn dropped_now() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

/// Draws, mesh dispatches and dispatches recorded but not run on the host
/// (no host pipeline) since the last call.
pub(crate) fn take_dropped() -> u64 {
    DROPPED.swap(0, Ordering::Relaxed)
}
/// A root SRV's dynamic slot in a list, and the host copy it shows.
type RootSlot = (u32, Option<std::sync::Arc<crate::shadow::Shadow>>);

/// Buffer views of the heap whose slot showed another host buffer than
/// the copy the pass brought up to date for them, since the start
/// (diagnostics; for the memory line). It stays 0 while the pass and the
/// slots agree; with `VICTORY_VIEW_EXTENT=0` it counts the views that were
/// read stale.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_VIEWS_ELSEWHERE: AtomicU64 = AtomicU64::new(0);
/// Passes over the view heap's buffer views for shaders that pick them by
/// index ([`State::heap_buffers`]), and the microseconds they took.
pub(crate) static HEAP_BUFFER_PASSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_BUFFER_MICROS: AtomicU64 = AtomicU64::new(0);
/// Of the passes, nanoseconds since the last frame line: looking at slots,
/// the spans and refreshes of their copies, the texture side.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SPLIT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// (Fox tex-uploads, `VICTORY_LIST_CALLS`) The texture part of the heap pass
/// (`State::heap_textures`) in parts, ns: before the slots (queue upkeep and
/// the due list), fingerprints of rechecked slots, asking what is mapped, views
/// and mirrors of slots, the unchanged check, uploads sent ahead, uploads
/// recorded into the list (`readable`: host copy, staging, the copy), the rest
/// of the loop; then counts: passes, slots looked at, uploads recorded, ahead,
/// left for later (budget or time).
pub(crate) static TEX_PASS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];
const TEX_PASS_NAMES: [&str; 8] = [
    "before the slots (queue upkeep, due list)",
    "fingerprints",
    "asking what is mapped",
    "views and mirrors",
    "the unchanged check",
    "sent ahead",
    "uploads recorded (host copy, staging, copy)",
    "the rest of the loop",
];

/// (Fox tex-uploads) `VICTORY_TEX_PASS_PREFETCH=1` (default off): the heap
/// pass's texture part (`State::heap_textures`, run once a frame on the
/// recording thread that first binds the heap's table of strides, 5 ms a
/// frame standing still, 33 ms while the camera turns fast) first asks, for
/// the slots it is about to look at, on the view threads at once, what one
/// slot after another asked inside the loop: the fingerprint of a slot looked
/// at again, and how much of a placed texture's memory is mapped. The loop
/// then takes those answers. The answers are of the same pass, a moment
/// earlier (the loop took them up to tens of milliseconds apart before:
/// nothing ties title memory to this pass's moments). `=2` (verify): asked
/// again in the loop, the two compared and the differences counted (memory
/// that changed in between; few).
/// Also asked ahead: whether a slot's texture still holds what its host copy
/// holds (`texture::unchanged`, a read and digest of the texture's memory,
/// 20 us a slot of the pass while the camera turns), for the slot's texture
/// and first level as the loop finds them.
pub(crate) fn tex_prefetch() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match victory_core::env::var("VICTORY_TEX_PASS_PREFETCH").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("2" | "verify") => 2,
        _ => 0,
    })
}

/// (`VICTORY_TEX_PASS_PREFETCH`) Slots answered ahead, answers taken, verify
/// checks, differences; slots the last pass looked at.
pub(crate) static TEX_PREFETCH: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// (`VICTORY_TEX_PASS_PREFETCH`) An answer asked ahead for a slot: the
/// fingerprint of a slot looked at again (span, print), the bytes mapped of a
/// placed texture (address, bytes, mapped), and whether its texture is
/// unchanged (title texture, first level, answer).
type TexAnswer = (Option<(u64, u64, u64)>, Option<(u64, u64, u64)>, Option<(usize, u32, bool)>);

/// (`VICTORY_TEX_PASS_PREFETCH`) For each of `due`'s first slots: the
/// fingerprint of a slot looked at again (its span), and the bytes mapped of a
/// placed texture's memory, asked on the view threads.
fn tex_prefetch_answers(
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
    due: &[(u32, u64)],
) -> Vec<TexAnswer> {
    // About as many as the last pass looked at, and some.
    let last = TEX_PREFETCH[4].load(Ordering::Relaxed) as usize;
    let n = due.len().min(last + last / 2 + 64);
    struct Shared<'a>(&'a crate::descriptor::Heap, &'a crate::descriptor::host::HostHeap);
    // SAFETY: both are free-threaded (any thread of the title's calls them).
    unsafe impl Sync for Shared<'_> {}
    let shared = Shared(heap, host);
    let answers: Vec<std::sync::OnceLock<TexAnswer>> = (0..n).map(|_| Default::default()).collect();
    const AT_A_TIME: usize = 32;
    let parts = n.div_ceil(AT_A_TIME);
    crate::land::each_view(false, parts, &|p| {
        let shared = &shared;
        for i in p * AT_A_TIME..((p + 1) * AT_A_TIME).min(n) {
            let index = due[i].0;
            let print = shared.1.texture_slot_checked(index).map(|(at, len, ..)| (at, len, crate::texture::fingerprint(at, len)));
            let view = shared.0.handle(index).and_then(crate::descriptor::view);
            let mapped = match &view {
                Some(View::Placed(false, resource, desc)) => {
                    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                    let first = crate::resource::first_mip(desc);
                    let len = crate::resource::placed_bytes_from(resource, first).unwrap_or(1);
                    Some((address, len, crate::texture::mapped_bytes(address as *const u8, len as usize)))
                }
                _ => None,
            };
            // The unchanged check, for the texture and level the loop will find
            // (of a placed view: the texture placed there, from its first level),
            // where there is something mapped to look at.
            let same = if mapped.is_none_or(|m| m.2 > 0) {
                let (resource, first) = match &view {
                    Some(v @ View::Placed(false, _, desc)) => match crate::descriptor::host::placed_texture(v) {
                        Some(View::Shader(r, _)) => (Some(r), crate::resource::first_mip(desc)),
                        _ => (None, 0),
                    },
                    Some(View::Shader(r, _)) => (Some(*r), 0),
                    _ => (None, 0),
                };
                resource
                    .filter(|&r| crate::resource::host_resource(r as This).is_some_and(crate::texture::title_written))
                    .filter(|&r| !crate::texture::is_staged(r as This))
                    .map(|r| (r, first, crate::texture::unchanged(r as This, first)))
            } else {
                None
            };
            let _ = answers[i].set((print, mapped, same));
        }
    });
    TEX_PREFETCH[0].fetch_add(n as u64, Ordering::Relaxed);
    answers.into_iter().map(|a| a.into_inner().unwrap_or((None, None, None))).collect()
}

/// (Meter) At the end of the heap pass's loop: its time less the parts timed
/// inside it goes to part 7.
#[cfg(feature = "diagnostics")]
struct LoopEnd(std::time::Instant, u64);

#[cfg(feature = "diagnostics")]
impl Drop for LoopEnd {
    fn drop(&mut self) {
        if !crate::drawmeter::on() {
            return;
        }
        let all = self.0.elapsed().as_nanos() as u64;
        let parts: u64 = (1..7).map(|i| TEX_PASS[i].load(Ordering::Relaxed)).sum::<u64>().saturating_sub(self.1);
        TEX_PASS[7].fetch_add(all.saturating_sub(parts), Ordering::Relaxed);
    }
}

/// (Fox tex-uploads, `VICTORY_LIST_CALLS`) The heap pass's setup before its
/// slots, ns by call (see [`TEX_PRE_NAMES`]).
pub(crate) static TEX_PRE: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
const TEX_PRE_NAMES: [&str; 12] = [
    "room asked",
    "idle let go",
    "held slots due (room)",
    "remapped slots due",
    "bake-written slots due",
    "short slots due",
    "views remade",
    "slot flips",
    "waiting slots due",
    "the due list",
    "card accounting",
    "the rest",
];

/// `f`, its time added to [`TEX_PRE`] part `i` when the meter runs.
#[inline]
fn tex_pre<R>(i: usize, f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "diagnostics")]
    if crate::drawmeter::on() {
        let started = std::time::Instant::now();
        let r = f();
        TEX_PRE[i].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        return r;
    }
    let _ = i;
    f()
}

/// (Fox tex-uploads, `VICTORY_LIST_CALLS`) The heap pass's loop, slot by
/// slot, in stretches: ns of each, and how many slots reached its end (see
/// [`TEX_LAP_NAMES`]); the last one is the tail of a slot after the last
/// point it reached (its bookkeeping and the upload's).
/// (Meter) Inside the stretch "host texture, title-written, staged, unchanged":
/// ns of the placed texture found, the host texture, title-written, staged.
pub(crate) static TEX_S5: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// `f`, its time added to [`TEX_S5`] part `i` when the meter runs.
#[inline]
fn s5<R>(i: usize, f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "diagnostics")]
    if crate::drawmeter::on() {
        let started = std::time::Instant::now();
        let r = f();
        TEX_S5[i].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        return r;
    }
    let _ = i;
    f()
}

pub(crate) static TEX_LAP: [[AtomicU64; 2]; 9] = [const { [const { AtomicU64::new(0) }; 2] }; 9];
const TEX_LAP_NAMES: [&str; 9] = [
    "budget and the recheck (queue lookup, fingerprint, recheck kept)",
    "a placed view: decoded, mapped bytes, here/later",
    "a texture object's view: host-owned?",
    "room and admission",
    "shows another / shows after / the view or mirror",
    "host texture, title-written, staged, unchanged",
    "the unchanged branch's bookkeeping",
    "sent ahead, upload recorded (readable)",
    "after the last point (done, later, recheck, flips)",
];

/// A slot's stretches (`TEX_LAP`).
struct Laps(Option<std::time::Instant>);

impl Laps {
    #[inline]
    fn new() -> Self {
        #[cfg(feature = "diagnostics")]
        if crate::drawmeter::on() {
            return Laps(Some(std::time::Instant::now()));
        }
        Laps(None)
    }
    #[inline]
    fn at(&mut self, i: usize) {
        if let Some(was) = self.0 {
            let now = std::time::Instant::now();
            TEX_LAP[i][0].fetch_add((now - was).as_nanos() as u64, Ordering::Relaxed);
            TEX_LAP[i][1].fetch_add(1, Ordering::Relaxed);
            self.0 = Some(now);
        }
    }
}

impl Drop for Laps {
    fn drop(&mut self) {
        if let Some(was) = self.0 {
            TEX_LAP[8][0].fetch_add(was.elapsed().as_nanos() as u64, Ordering::Relaxed);
            TEX_LAP[8][1].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// `f`, its time added to [`TEX_PASS`] part `i` when the meter runs.
#[inline]
fn tex_timed<R>(i: usize, f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "diagnostics")]
    if crate::drawmeter::on() {
        let started = std::time::Instant::now();
        let r = f();
        TEX_PASS[i].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        return r;
    }
    let _ = i;
    f()
}

/// For the list-call lines.
#[cfg(feature = "diagnostics")]
pub(crate) fn tex_pass_line(frames: f64) {
    if !crate::drawmeter::on() {
        return;
    }
    let v: [u64; 13] = std::array::from_fn(|i| TEX_PASS[i].swap(0, Ordering::Relaxed));
    let f = frames.max(1.0);
    let parts: Vec<String> = (0..8).map(|i| format!("{} {:.2} ms", TEX_PASS_NAMES[i], v[i] as f64 / 1e6 / f)).collect();
    if tex_prefetch() != 0 {
        let p: [u64; 8] = std::array::from_fn(|i| if i == 4 { 0 } else { TEX_PREFETCH[i].swap(0, Ordering::Relaxed) });
        tracing::info!(
            "the heap pass's askings ahead (VICTORY_TEX_PASS_PREFETCH={}) per frame: {:.0} slots asked about, {:.0} fingerprint/mapped answers taken, \
             {:.0} unchanged answers taken; verify {:.0} fingerprint/mapped asked again, {:.0} different, {:.0} unchanged asked again, {:.0} different \
             (memory changed in between)",
            tex_prefetch(),
            p[0] as f64 / f,
            p[1] as f64 / f,
            p[5] as f64 / f,
            p[2] as f64 / f,
            p[3] as f64 / f,
            p[6] as f64 / f,
            p[7] as f64 / f
        );
    }
    {
        let mut pre: [u64; 12] = std::array::from_fn(|i| TEX_PRE[i].swap(0, Ordering::Relaxed));
        // The rest of the setup: all of it (with the askings ahead) less the calls timed.
        pre[11] = v[0].saturating_sub(pre[..11].iter().sum());
        let pre: Vec<String> = (0..12).map(|i| format!("{} {:.2}", TEX_PRE_NAMES[i], pre[i] as f64 / 1e6 / f)).collect();
        tracing::info!("the heap pass's setup per frame, ms (VICTORY_LIST_CALLS): {}", pre.join(", "));
        let laps: Vec<String> = (0..9)
            .map(|i| {
                let [ns, n] = [0, 1].map(|k| TEX_LAP[i][k].swap(0, Ordering::Relaxed));
                format!("{} {:.2} ms ({:.0} slots, {:.1} us each)", TEX_LAP_NAMES[i], ns as f64 / 1e6 / f, n as f64 / f, ns as f64 / 1e3 / n.max(1) as f64)
            })
            .collect();
        let s: [u64; 4] = std::array::from_fn(|i| TEX_S5[i].swap(0, Ordering::Relaxed));
        tracing::info!(
            "the heap pass's slots per frame by stretch (VICTORY_LIST_CALLS): {}; inside the host-texture stretch: placed texture found {:.2} ms, host texture {:.2}, title-written {:.2}, staged {:.2}",
            laps.join("; "),
            s[0] as f64 / 1e6 / f,
            s[1] as f64 / 1e6 / f,
            s[2] as f64 / 1e6 / f,
            s[3] as f64 / 1e6 / f
        );
    }
    tracing::info!(
        "the heap pass's textures per frame, on the recording thread that runs it (VICTORY_LIST_CALLS): {:.1} passes, {:.0} slots looked at, {:.0} uploads recorded, \
         {:.0} sent ahead, {:.1} passes cut by their bytes or time; {}",
        v[8] as f64 / f,
        v[9] as f64 / f,
        v[10] as f64 / f,
        v[11] as f64 / f,
        v[12] as f64 / f,
        parts.join(", ")
    );
}

/// Passes after which every buffer slot of the heap was looked at again.
const HEAP_ROUND: u64 = 16;

/// Whether the slots looked at again for no write are a part of them at
/// every pass, each slot at every sixteenth (`VICTORY_HEAP_SPREAD=0`: all of
/// them at every sixteenth pass, as before).
///
/// All at once was some 115 ms on a thread that records the frame, every
/// sixteenth frame (72,000 slots; run record-1: 11 ms a pass in the lines
/// without such a pass, 22 in those of ten frames with one). A slot is
/// looked at as often as before.
fn heap_spread() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_HEAP_SPREAD").is_none_or(|v| v != "0"))
}

fn heap_parts() -> u64 {
    static PARTS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *PARTS.get_or_init(|| {
        victory_core::env::var("VICTORY_HEAP_PARTS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n >= 1)
            .map(|n| n.min(u32::MAX as u64))
            .unwrap_or(HEAP_ROUND)
    })
}

fn changed_limit() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        victory_core::env::var("VICTORY_HEAP_CHANGED_MAX")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(4096)
    })
}

fn pass_limit() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        victory_core::env::var("VICTORY_HEAP_PASS_MAX")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(2048)
    })
}

/// The host copy and range the buffer view of each of a heap's slots reads
/// ([`State::heap_buffers`]), by slot.
#[derive(Default)]
struct HeapRanges<T>(Vec<Option<(T, u64, u64)>>);

/// Descriptor-derived references belong to the heap that produced them.
pub(crate) struct BufferSweep {
    passes: u64,
    ranges: HeapRanges<std::sync::Arc<crate::shadow::Shadow>>,
    // Last refresh frame and covered interval for throttled, unwatched copies.
    unwatched: std::collections::HashMap<u64, (u64, u64, u64)>,
    // Written slots a pass did not get to, for the next one.
    pending: Vec<u32>,
    // (KLBF_HEAP_SKIP) Per slot, the record its kept range was found from, and whether it is an unordered view.
    records: Vec<Option<([u32; 3], bool)>>,
}

impl Default for BufferSweep {
    fn default() -> Self {
        Self {
            passes: 0,
            ranges: HeapRanges(Vec::new()),
            unwatched: Default::default(),
            pending: Vec::new(),
            records: Vec::new(),
        }
    }
}

/// `KLBF_HEAP_SKIP=1` (off by default): the heap's buffer pass keeps the range of a written slot whose record
/// (tag, entry, generation) is still the one that range was found from, without finding its copy again.
/// Slots forgotten for the round (`forget_part`) are always looked at. Idea from Paradoxo321's rodrion-vi.
/// `KLBF_HEAP_SKIP_VERIFY=1` (with it): each such slot is looked at anyway, what was found is used, and a
/// difference with the kept range is counted and logged (it should never happen).
fn heap_skip() -> (bool, bool) {
    static ON: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = |name| victory_core::env::var_os(name).is_some_and(|v| v == "1");
        (on("KLBF_HEAP_SKIP"), on("KLBF_HEAP_SKIP_VERIFY"))
    })
}

/// (`KLBF_HEAP_SKIP`) Slots kept without a look; of those checked by `KLBF_HEAP_SKIP_VERIFY`, the ones whose
/// look found something else.
pub(crate) static HEAP_SKIPPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// What a slot keeps from the last pass (`KLBF_HEAP_SKIP`): its range and unordered flag, if the record it
/// holds `now` is the one they were found from.
fn kept_if_same<T: Clone>(
    range: Option<&(T, u64, u64)>,
    was: Option<&([u32; 3], bool)>,
    now: Option<[u32; 3]>,
) -> Option<((T, u64, u64), bool)> {
    let ((record, written), range) = (was?, range?);
    (now? == *record).then(|| (range.clone(), *written))
}

impl<T> HeapRanges<T> {
    fn set(&mut self, slot: u32, range: Option<(T, u64, u64)>) {
        let slot = slot as usize;
        if range.is_none() && slot >= self.0.len() {
            return;
        }
        if slot >= self.0.len() {
            self.0.resize_with(slot + 1, || None);
        }
        self.0[slot] = range;
    }

    fn get(&self, slot: u32) -> Option<&(T, u64, u64)> {
        self.0.get(slot as usize)?.as_ref()
    }

    /// Forgets the slots of one of `parts` parts
    /// (`HostHeap::buffer_slots_of`).
    fn forget_part(&mut self, part: u32, parts: u32) {
        self.0.iter_mut().skip(part as usize).step_by(parts as usize).for_each(|r| *r = None);
    }

    fn ranges(&self) -> impl Iterator<Item = &(T, u64, u64)> {
        self.0.iter().flatten()
    }
}

#[cfg(test)]
mod heap_range_tests {
    use super::{HEAP_ROUND, HeapRanges, kept_if_same};

    /// (`KLBF_HEAP_SKIP`) A slot keeps its range only when its record is the one the range was found from,
    /// and it still has a range (not forgotten for the round).
    #[test]
    fn a_slot_keeps_its_range_only_with_the_same_record() {
        let mut ranges = HeapRanges(Vec::new());
        ranges.set(4, Some(("copy", 16, 32)));
        let was = ([7, 1, 2], true);
        assert_eq!(kept_if_same(ranges.get(4), Some(&was), Some([7, 1, 2])), Some((("copy", 16, 32), true)));
        assert_eq!(kept_if_same(ranges.get(4), Some(&was), Some([7, 1, 3])), None, "a new generation");
        assert_eq!(kept_if_same(ranges.get(4), Some(&was), None), None, "no view any more");
        assert_eq!(kept_if_same(ranges.get(4), None, Some([7, 1, 2])), None, "no record kept");
        ranges.forget_part(0, 4);
        assert_eq!(kept_if_same(ranges.get(4), Some(&was), Some([7, 1, 2])), None, "forgotten for the round");
        assert_eq!(kept_if_same(ranges.get(99), Some(&was), Some([7, 1, 2])), None, "past the end");
    }

    /// Round by round every slot is looked at again once, whatever was
    /// written between, and what a slot holds is what was found last.
    #[test]
    fn every_slot_is_looked_at_again_in_a_round() {
        const SLOTS: u32 = 1000;
        let mut ranges = HeapRanges(Vec::new());
        ranges.set(7, None);
        assert_eq!(ranges.ranges().count(), 0);
        for slot in (0..SLOTS).step_by(3) {
            ranges.set(slot, Some(((), 0, 1)));
        }
        let parts = HEAP_ROUND as u32;
        for pass in 1..=HEAP_ROUND {
            let part = (pass % HEAP_ROUND) as u32;
            ranges.forget_part(part, parts);
            for slot in (0..SLOTS).step_by(3).filter(|slot| slot % parts == part) {
                assert!(ranges.0[slot as usize].is_none(), "slot {slot} not forgotten");
                ranges.set(slot, Some(((), pass, pass)));
            }
            assert_eq!(ranges.ranges().count(), SLOTS.div_ceil(3) as usize);
        }
        assert!(ranges.ranges().all(|r| r.1 != 0), "a slot not looked at in a round");
        ranges.set(3, None);
        assert_eq!(ranges.ranges().count(), SLOTS.div_ceil(3) as usize - 1);
    }

    /// The spans of 4,400 copies from the ranges of 72,000 slots, as a pass
    /// makes them, by slot and from the table they were in. Run with
    /// `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn spans_of_a_pass() {
        use std::collections::HashMap;
        use std::sync::Arc;
        let copies: Vec<Arc<u64>> = (0..4400).map(Arc::new).collect();
        let (mut table, mut slots) = (HashMap::new(), HeapRanges(Vec::new()));
        for slot in 0..72_000u32 {
            let copy = &copies[slot as usize * 7919 % 4400];
            table.insert(slot, (copy.clone(), u64::from(slot), u64::from(slot) + 64));
            slots.set(slot, Some((copy.clone(), u64::from(slot), u64::from(slot) + 64)));
        }
        fn join<S: std::hash::BuildHasher + Default>(ranges: &mut dyn Iterator<Item = &(Arc<u64>, u64, u64)>) -> usize {
            let mut spans: HashMap<usize, (Arc<u64>, u64, u64), S> = HashMap::default();
            for (copy, from, to) in ranges {
                let span = spans.entry(Arc::as_ptr(copy) as usize).or_insert_with(|| (copy.clone(), *from, *to));
                span.1 = span.1.min(*from);
                span.2 = span.2.max(*to);
            }
            spans.len()
        }
        let best = |f: &mut dyn FnMut() -> usize| {
            (0..30)
                .map(|_| {
                    let t = std::time::Instant::now();
                    assert_eq!(f(), 4400);
                    t.elapsed().as_secs_f64() * 1e3
                })
                .fold(f64::MAX, f64::min)
        };
        println!(
            "{:.2} ms from the table, {:.2} ms by slot",
            best(&mut || join::<std::hash::RandomState>(&mut table.values())),
            best(&mut || join::<std::hash::BuildHasherDefault<crate::host::AddressHash>>(&mut slots.ranges())),
        );
    }
}

/// Textures brought up to date for shaders that pick them by index
/// ([`State::heap_textures`]), the bytes of their memory, and the slots
/// still waiting.
pub(crate) static HEAP_TEXTURES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_TEXTURE_BYTES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_TEXTURES_WAITING: AtomicU64 = AtomicU64::new(0);
/// Passes that made no texture because the card had no room
/// (`crate::resource::room`), for the memory line.
pub(crate) static HEAP_TEXTURES_FULL: AtomicU64 = AtomicU64::new(0);

/// Frames after a whole upload of a texture picked by index at which its
/// memory is looked at again, each counted from the look before.
const RECHECK_FRAMES: [u64; 5] = [4, 12, 40, 120, 400];

/// Looks at uploaded textures picked by index that found the memory as it
/// was, and that found it changed (uploaded again), since the start.
pub(crate) static HEAP_TEXTURES_RECHECKED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Uploads of textures already on the card made while it had no room for
/// new ones, since the start.
pub(crate) static HEAP_TEXTURES_REUPLOADED_FULL: AtomicU64 = AtomicU64::new(0);

/// Whether a pass over the textures picked by index on a full card holds
/// back the slots that need a new host copy (`VICTORY_FULL_CARD_PASS=0`:
/// no, as before: they stay due, each pass looks at the same ones again
/// and stops at the 257th). Held back, such a slot is looked at again
/// after about four seconds or as soon as the card has room, and the pass
/// goes on to the slots behind it: the ones whose host copy exists and
/// only wants bringing up to date, and the ones whose memory went (letting
/// their host copies go is what makes room). What is uploaded while the
/// card has room is the same either way.
fn full_card_pass() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_FULL_CARD_PASS").is_none_or(|v| v != "0"))
}

/// `VICTORY_FULL_LET_GO_MS=<ms>` (unset: 500, speed set 2 with the spare scratch chunks, house
/// 8.65 -> 10.55 fps and boat 10.65 -> 12.7, run472-492; 0: every pass, as before): the
/// texture pass that finds the card without room lets idle copies go
/// at most once in that many ms. While the card stays full
/// (the house: 6.8 of 6.96 GB, the whole run) every pass did it: the walk
/// over every title texture, ranked by age (`resource::let_go_idle` under the
/// room rule, 15.25 ms each in run350) and the windows' (`shadow`), ~2 a
/// frame on the thread that records, the texture side of the heap pass 32 ms
/// a frame there (0.8 on the boat, which has room); what it let go between
/// two passes is the little that went idle in one frame. The once-a-second
/// sweep (`host::sweep`) and the room trim (`pool`) still let go as before.
fn full_let_go_ms() -> u64 {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        let ms = victory_core::env::var("VICTORY_FULL_LET_GO_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(500);
        if ms > 0 {
            tracing::info!(ms, "texture pass without room: idle copies let go at most once in that many ms (VICTORY_FULL_LET_GO_MS)");
        }
        ms
    })
}

/// Whether the texture pass that finds no room at `now` (ms) lets idle
/// copies go now ([`full_let_go_ms`]): always without the switch; else if
/// the last time is that long ago (one pass of several at once wins).
fn full_let_go_due(now: u64) -> bool {
    static LAST: AtomicU64 = AtomicU64::new(0);
    full_let_go_due_with(&LAST, full_let_go_ms(), now)
}

fn full_let_go_due_with(last: &AtomicU64, gap: u64, now: u64) -> bool {
    if gap == 0 {
        return true;
    }
    let was = last.load(Ordering::Relaxed);
    (was == 0 || now >= was.saturating_add(gap))
        && last
            .compare_exchange(was, now.max(1), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

/// Since the start ([`full_let_go_ms`]): the texture pass's lets-go of idle
/// copies with no room, their microseconds, those after which there was
/// room; passes with no room that left it out.
pub(crate) static FULL_LET_GO: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Whether a texture that has its host copy is still brought up to date
/// while the card has no room for new ones (`VICTORY_REUPLOAD_WHEN_FULL=0`:
/// no).
fn reupload_when_full() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_REUPLOAD_WHEN_FULL").is_none_or(|v| v != "0"))
}

/// Whether textures picked by index are looked at again after their upload
/// (`VICTORY_HEAP_RECHECK=0`: no).
fn heap_recheck() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_HEAP_RECHECK").is_none_or(|v| v != "0"))
}
/// Times a placed texture's slot was passed over because its memory is not
/// mapped.
pub(crate) static HEAP_TEXTURES_SAME: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_TEXTURES_AWAY: AtomicU64 = AtomicU64::new(0);
/// Slots the pass found up to date already: their texture is uploaded by
/// the draws that read it through a table (it has a staging buffer).
pub(crate) static HEAP_TEXTURES_TABLED: AtomicU64 = AtomicU64::new(0);
/// The queue of textures picked by index at the last pass
/// (`TextureQueue::census`): slots in it, due, waiting for their memory,
/// uploaded in part, and the frames the oldest due one has waited.
pub(crate) static HEAP_TEXTURES_QUEUE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Since the start: looks at a slot uploaded in part that found no more of
/// its memory mapped; uploads of textures not all mapped; and of those,
/// the ones whose first page was not there (asked by the first page alone,
/// as before, they counted as not there at all).
pub(crate) static HEAP_TEXTURES_PARTLY: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Marks the last traced draw as not run on the host.
#[cfg(feature = "diagnostics")]
fn dropped(pipeline: usize) {
    crate::pipeline::note_drop(pipeline as This);
    if let Some(last) = FRAME.lock().unwrap_or_else(|e| e.into_inner()).last_mut() {
        last.push_str(" DROPPED");
    }
}

/// Dispatches run on the host so far.
static DISPATCHED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dispatched() -> u64 {
    DISPATCHED.load(Ordering::Relaxed)
}

/// What a render target or depth view of the host is made from: the host
/// texture, and [`crate::descriptor::RtvRecord::key`].
type TargetKey = (usize, (usize, [u32; 7]));

/// The host address of a root view: its buffer's host copy, or for a
/// constant buffer not 256-byte aligned there (the console needs 16) a
/// copy in upload memory.
/// shortcut: a root view has no size; constant buffers are taken as 64 KiB
/// (cut at their buffer's end), other views as all that is left of their
/// buffer. (They were taken as 1 MiB: 1,452 of the 2,021 mesh vertex
/// streams of a cutscene frame reach further, and what lay past the first
/// megabyte was never brought up to date - meshes without bodies, exploded
/// triangles. `VICTORY_ROOT_VIEW_MB` sets a limit again.)
fn root_view(list: &HostList, address: u64, srv: bool) -> Option<u64> {
    #[cfg(feature = "diagnostics")]
    let started = crate::drawmeter::on().then(std::time::Instant::now);
    let gpu = root_view_whole(list, address, srv);
    #[cfg(feature = "diagnostics")]
    if let Some(started) = started {
        use crate::drawmeter::{C, add};
        add(C::RootViews, 1);
        add(C::RootNs, started.elapsed().as_nanos() as u64);
    }
    gpu
}

fn root_view_whole(list: &HostList, address: u64, srv: bool) -> Option<u64> {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let limit = *LIMIT.get_or_init(|| {
        victory_core::env::var("VICTORY_ROOT_VIEW_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(u64::MAX, |mb| mb << 20)
    });
    let shadow = crate::shadow::find(address, 1)?;
    let len = shadow
        .left(address)
        .min(if srv { limit } else { 1 << 16 });
    let gpu = shadow.gpu(address);
    if srv || gpu % 256 == 0 {
        #[cfg(feature = "diagnostics")]
        crate::host::refresh_kind(0);
        shadow.refresh(list, address, len);
        #[cfg(feature = "diagnostics")]
        crate::book::root(gpu, len);
        return Some(gpu);
    }
    #[cfg(feature = "diagnostics")]
    crate::drawmeter::add(crate::drawmeter::C::RootCbvOff, 1);
    list.fill_scratch(address as *const u8, len)
}

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

fn set(roots: &mut Vec<Root>, slot: u32, root: Root) {
    let slot = slot as usize;
    if roots.len() <= slot {
        roots.resize(slot + 1, Root::None);
    }
    roots[slot] = root;
}

/// The pass over the buffer views of `heap` that shaders pick by index
/// ([`State::heap_buffers`]): their host slots are made, and the host copies
/// they show are to be refreshed.
fn heap_buffer_pass(heap: &crate::descriptor::Heap, host: &crate::descriptor::host::HostHeap, frame: u64) -> Vec<crate::host::aside::Refresh> {
    let started = std::time::Instant::now();
    // Per host heap: the host copy and range each slot's buffer view
    // reads, kept from pass to pass. Only the slots written since the
    // last pass are looked at again (83,000 slots a pass otherwise, 0.1 s
    // at best); all of them every 16 passes, because a view of a
    // released resource goes stale without a write, and a slot written
    // before its memory had a host copy is only made then.
    let mut kept = host.buffer_sweep.lock().unwrap_or_else(|e| e.into_inner());
    let spread = heap_spread();
    let parts = heap_parts();
    let changed = host.buffer_changes();
    let changed = if spread {
        let pending = &mut kept.pending;
        pending.extend(changed);
        pending.sort_unstable();
        pending.dedup();
        let limit = changed_limit();
        let take = if limit == 0 { pending.len() } else { pending.len().min(limit) };
        pending.drain(..take).collect()
    } else {
        changed
    };
    let BufferSweep { passes, ranges, unwatched, pending, records } = &mut *kept;
    let all = !spread && (*passes == 0 || *passes % parts == 0);
    let slots = if all {
        ranges.0.clear();
        host.buffer_slots()
    } else if spread {
        // The written ones, and this pass's part of the others.
        let (part, parts_u32) = ((*passes % parts) as u32, parts as u32);
        ranges.forget_part(part, parts_u32);
        let mut slots = host.buffer_slots_of(part, parts_u32);
        slots.extend(changed);
        let limit = pass_limit();
        if limit > 0 && slots.len() > limit {
            let deferred = slots.split_off(limit);
            pending.extend(deferred);
            pending.sort_unstable();
            pending.dedup();
        }
        slots
    } else {
        changed
    };
    *passes += 1;
    // Whether the device was there before the pass: a view that removes
    // it is named below.
    static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
    let mut unordered = Vec::new();
    /// The title's heap, for the threads that look.
    struct Shared<'a>(&'a crate::descriptor::Heap);
    // SAFETY: a heap is free-threaded (its methods are called by any thread of
    // the title's), and it lives until all of them have looked.
    unsafe impl Sync for Shared<'_> {}
    impl Shared<'_> {
        fn handle(&self, index: u32) -> Option<u64> {
            self.0.handle(index)
        }
    }
    let heap = Shared(heap);
    let (skip, verify) = heap_skip();
    let (kept_ranges, kept_records) = (&*ranges, &*records);
    // What a slot of the title's shows: its copy and range, and whether it is
    // an unordered view; with `KLBF_HEAP_SKIP`, the record they were found from.
    let look = |index: u32| {
        // A draw's table's: the draw brings what it reads up to date.
        if host.copied_tabled(index, frame) {
            return (None, None);
        }
        let Some(handle) = heap.handle(index) else { return (None, None) };
        let record = if skip { crate::descriptor::record_at(handle) } else { None };
        let again = if skip {
            kept_if_same(kept_ranges.get(index), kept_records.get(index as usize).and_then(Option::as_ref), record)
        } else {
            None
        };
        // The host slot is still made (cheap when it already shows this record): only finding its copy is saved.
        let Some(view) = host.mirror(index, handle, true) else { return (None, record) };
        if again.is_some() {
            HEAP_SKIPPED[0].fetch_add(1, Ordering::Relaxed);
            if !verify {
                return (again, record);
            }
        }
        let found = 'found: {
            // The copy the slot shows (`buffer_copy`), not the one the
            // view's range alone would find.
            let Some((shadow, address, len)) = crate::descriptor::host::buffer_copy(&view) else { break 'found None };
            #[cfg(feature = "diagnostics")]
            if host.shows(index, &shadow.buffer) == Some(false) {
                HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
            }
            let written = crate::picked::on() && view_kind(&view) == Some(ResourceType::Uav);
            Some(((shadow, address, address + len), written))
        };
        if let Some(((kept, from, to), written)) = &again {
            let same = found.as_ref().is_some_and(|((shadow, f, t), w)| {
                std::sync::Arc::ptr_eq(shadow, kept) && (f, t, w) == (from, to, written)
            });
            if !same {
                let n = HEAP_SKIPPED[1].fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::warn!(n, index, "KLBF_HEAP_SKIP_VERIFY: a slot with the same record would have kept a range that changed");
                }
            }
        }
        (found, record)
    };
    // Some slots at a time, on several threads.
    const AT_A_TIME: usize = 256;
    let parts: Vec<&[u32]> = slots.chunks(AT_A_TIME).collect();
    let found: Vec<std::sync::OnceLock<Vec<_>>> = parts.iter().map(|_| Default::default()).collect();
    crate::land::each_view(false, parts.len(), &|n| {
        let looked: Vec<_> = parts[n].iter().map(|&index| (index, look(index))).collect();
        // (After each piece while the device lives: a cheap query.)
        if alive
            && let Some(why) = crate::descriptor::host::device_removed()
            && !GONE.swap(true, Ordering::Relaxed)
        {
            let last: Vec<String> = parts[n]
                .iter()
                .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                .map(|s| s.chars().take(200).collect())
                .collect();
            tracing::error!(why, "the host device went while buffer views of the heap were made; perhaps one of: {last:#?}");
            crate::host::log_removal_context();
        }
        let _ = found[n].set(looked);
    });
    for (index, (shows, record)) in found.into_iter().filter_map(std::sync::OnceLock::into_inner).flatten() {
        if skip {
            let slot = index as usize;
            if records.len() <= slot {
                records.resize(slot + 1, None);
            }
            records[slot] = record.zip(shows.as_ref().map(|(_, written)| *written));
        }
        let range = shows.map(|(range, written)| {
            if written {
                unordered.push(range.clone());
            }
            range
        });
        ranges.set(index, range);
    }
    if crate::picked::on() {
        crate::picked::shown(unordered, all);
    }
    #[cfg(feature = "diagnostics")]
    let looked = std::time::Instant::now();
    // Per host copy, the span its picked views cover.
    let mut spans: crate::host::ByCopy<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)> = Default::default();
    let mut views = 0u32;
    for (shadow, from, to) in ranges.ranges() {
        views += 1;
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        let span = spans.entry(key).or_insert_with(|| (shadow.clone(), *from, *to));
        span.1 = span.1.min(*from);
        span.2 = span.2.max(*to);
    }
    let bytes: u64 = spans.values().map(|s| s.2 - s.1).sum();
    // Memory that is not write-watched is copied whole by every refresh.
    // It was once refreshed only every 120 frames (unmapped pages read
    // one by one cost 14 GB a frame in run 11, before they were
    // remembered): streamed geometry then drew from stale buffers, and
    // the garbage ended runs (the card stopped answering 14-90 frames
    // into the opening cutscene; with every frame it ran on). The pass
    // costs some 30 ms a frame this way.
    static EVERY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let every = *EVERY.get_or_init(|| {
        victory_core::env::var("VICTORY_UNWATCHED_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1)
    });
    let mut found = Vec::with_capacity(spans.len());
    let mut next_unwatched = std::collections::HashMap::new();
    for (shadow, from, to) in spans.values() {
        if every > 1 && shadow.unwatched() {
            let id = shadow.id();
            if let Some(&(last, low, high)) = unwatched.get(&id)
                && frame >= last && frame - last < every && low <= *from && *to <= high
            {
                next_unwatched.insert(id, (last, low, high));
                continue;
            }
            next_unwatched.insert(id, (frame, *from, *to));
        }
        found.push((shadow.clone(), *from, (*to).min(*from + shadow.left(*from))));
    }
    *unwatched = next_unwatched;
    drop(kept);
    #[cfg(feature = "diagnostics")]
    let refreshed = std::time::Instant::now();
    crate::watch::look_at_holes();
    #[cfg(feature = "diagnostics")]
    for (sum, time) in HEAP_SPLIT.iter().zip([looked - started, refreshed - looked]) {
        sum.fetch_add(time.as_nanos() as u64, Ordering::Relaxed);
    }
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    // The first pass and every growth of the set by half.
    let seen = LOGGED.load(Ordering::Relaxed);
    if u64::from(views) > seen + seen / 2 {
        LOGGED.store(u64::from(views), Ordering::Relaxed);
        tracing::info!(
            slots = slots.len(),
            views,
            skipped = HEAP_SKIPPED[0].load(Ordering::Relaxed),
            copies = spans.len(),
            mb = bytes >> 20,
            ms = started.elapsed().as_millis(),
            "buffer views of the heap made ready for shaders that pick them by index"
        );
    }
    found
}

impl State {
    pub(crate) fn reset(&mut self, pipeline: This) {
        *self = State::default();
        self.pipeline = pipeline as usize;
    }

    /// The title's topology; console-only ones become host lists (see
    /// [`crate::primitive`]).
    pub(crate) fn set_topology(&mut self, list: &HostList, topology: u32) {
        self.topology = topology;
        self.topology_set = true;
        let host = match topology {
            RECTANGLES => 4,
            TRIANGLE_FAN | LINE_LOOP | QUADS | QUAD_STRIP => {
                once!(topology, "console topology drawn as a triangle list");
                4
            }
            t => t,
        };
        // SAFETY: an open list.
        unsafe {
            list.list
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(host as i32))
        };
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: This) {
        self.pipeline = pipeline as usize;
    }

    pub(crate) fn set_heaps(&mut self, heaps: &[This]) {
        self.heaps = [0; 2];
        for &h in heaps {
            if !h.is_null() {
                let samplers = crate::descriptor::heap(h).samplers();
                self.heaps[usize::from(samplers)] = h as usize;
            }
        }
        if tables_fast() {
            self.heap_binding = next_heap_binding();
            self.entry_generation = 0;
        }
    }

    fn roots(&mut self, compute: bool) -> &mut Vec<Root> {
        if compute {
            &mut self.compute
        } else {
            &mut self.graphics
        }
    }

    pub(crate) fn set_table(&mut self, compute: bool, slot: u32, handle: u64) {
        set(self.roots(compute), slot, Root::Table(handle));
    }

    pub(crate) fn set_view(&mut self, compute: bool, slot: u32, address: u64) {
        set(self.roots(compute), slot, Root::View(address));
    }

    pub(crate) fn set_constants(&mut self, compute: bool, slot: u32, values: &[u32], offset: u32) {
        let roots = self.roots(compute);
        let s = slot as usize;
        if !matches!(roots.get(s), Some(Root::Constants(_))) {
            set(roots, slot, Root::Constants(Vec::new()));
        }
        if let Root::Constants(c) = &mut roots[s] {
            let end = offset as usize + values.len();
            if c.len() < end {
                c.resize(end, 0);
            }
            c[offset as usize..end].copy_from_slice(values);
        }
    }

    pub(crate) fn set_vertex_buffers(&mut self, start: u32, views: &[VertexView]) {
        if crate::loadmeter::on() {
            for v in views {
                crate::loadmeter::view(v.address, u64::from(v.size), crate::loadmeter::ViewKind::Vertex);
            }
        }
        for (i, v) in views.iter().enumerate() {
            if let Some(slot) = self.vertex.get_mut(start as usize + i) {
                *slot = *v;
            }
        }
    }

    pub(crate) fn clear_vertex_buffers(&mut self, start: u32, count: u32) {
        for slot in self.vertex.iter_mut().skip(start as usize).take(count as usize) {
            *slot = VertexView::default();
        }
    }

    pub(crate) fn set_index_buffer(&mut self, view: Option<&IndexView>) {
        if let Some(v) = view
            && crate::loadmeter::on()
        {
            crate::loadmeter::view(v.address, u64::from(v.size), crate::loadmeter::ViewKind::Index);
        }
        self.index = view.copied().unwrap_or_default();
    }

    /// Render targets and depth, set on the host list at once, unless it has
    /// the same ones already: the title sets the same targets again and
    /// again, each time a host view per target and a call of the driver
    /// (25,662 times in a frame of another fork). `VICTORY_BIND_CACHE=0`
    /// sets them every time.
    pub(crate) fn set_targets(&mut self, list: &HostList, handles: &[u64], depth: u64) {
        let Some(host) = crate::host::host() else {
            return;
        };
        self.target_handles.clear();
        self.target_handles.extend_from_slice(handles);
        self.depth_handle = depth;
        self.targets_set = true;
        self.targets.clear();
        let mut views = Vec::with_capacity(handles.len());
        let mut keys = Vec::with_capacity(handles.len());
        // The formats of the host views, for the draws' pipelines.
        let mut formats = [0u32; 9];
        for &h in handles {
            let Some(record) = crate::descriptor::rtv_record(h) else {
                once!(
                    handle = format_args!("{h:#x}"),
                    "render target without a recorded view"
                );
                continue;
            };
            let Some(texture) = crate::resource::host_resource(record.resource) else {
                // A typed null view (or a target without a host copy) still
                // takes its slot: left out, the next live target would move
                // into it and the pixel shader's outputs reach the wrong
                // targets.
                // shortcut: a view without a description or a format has no
                // null view to stand for it and is left out, as before.
                let null = record
                    .desc()
                    .filter(|d| d.Format.0 != 0 && d.ViewDimension.0 != 0);
                if let Some(desc) = null {
                    if views.len() < 8 {
                        formats[views.len()] = desc.Format.0 as u32;
                    }
                    views.push((None, Some(desc)));
                    keys.push((0, record.key()));
                }
                continue;
            };
            self.targets.push(record.resource as usize);
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            if views.len() < 8 {
                formats[views.len()] = bound_format(texture, record.desc().map(|d| d.Format));
            }
            views.push((Some(texture), record.desc()));
            keys.push((texture.as_raw() as usize, record.key()));
        }
        self.depth = 0;
        self.depth_state = DEPTH_WRITE;
        let dsv = crate::descriptor::dsv_record(depth).and_then(|record| {
            let texture = crate::resource::host_resource(record.resource)?;
            self.depth = record.resource as usize;
            self.depth_state = depth_state(texture, record.depth_desc().as_ref());
            formats[8] = bound_format(texture, record.depth_desc().map(|d| d.Format));
            if crate::resource::depth_and_unordered(record.resource) {
                crate::resource::DEPTH_UNORDERED[1].fetch_add(1, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            Some((texture, record))
        });
        self.target_formats = formats;
        let now = (keys, dsv.as_ref().map(|(texture, record)| (texture.as_raw() as usize, record.key())));
        static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *CACHE
            .get_or_init(|| victory_core::env::var("VICTORY_BIND_CACHE").map_or(true, |v| v != "0"))
            && self.host_targets.as_ref() == Some(&now)
        {
            return;
        }
        self.host_targets = Some(now);
        let rtvs: Vec<_> = views.iter().map(|(texture, desc)| host.rtv(*texture, desc.as_ref())).collect();
        let dsv = dsv.map(|(texture, record)| host.dsv(texture, record.depth_desc().as_ref()));
        let handles: Vec<_> = rtvs.iter().map(crate::host::CpuView::handle).collect();
        let depth_handle = dsv.as_ref().map(crate::host::CpuView::handle);
        // SAFETY: an open list; the views were just made.
        unsafe {
            list.list.OMSetRenderTargets(
                handles.len() as u32,
                (!handles.is_empty()).then_some(handles.as_ptr()),
                false,
                depth_handle.as_ref().map(std::ptr::from_ref),
            )
        };
    }

    /// Viewports, scissors, the blend factor and the stencil reference: set
    /// on the host list at once, and kept for [`State::replay`].
    pub(crate) fn set_viewports(&mut self, list: &HostList, viewports: &[D3D12_VIEWPORT]) {
        #[cfg(feature = "diagnostics")]
        if let Some(v) = viewports.first() {
            crate::host::spans::viewport(v.Width as u32, v.Height as u32);
        }
        self.viewports.clear();
        self.viewports.extend_from_slice(viewports);
        crate::draw::viewports(list, viewports);
    }

    pub(crate) fn set_scissors(&mut self, list: &HostList, rects: &[RECT]) {
        self.scissors.clear();
        self.scissors.extend_from_slice(rects);
        if scissor_test() {
            // The experiment: every rectangle the title sets is widened to
            // the largest target there is, so nothing is cut by one. What
            // the listing shows (`op_text`) stays the title's own.
            let full = RECT {
                left: 0,
                top: 0,
                right: 16384,
                bottom: 16384,
            };
            crate::draw::scissors(list, &vec![full; rects.len()]);
            return;
        }
        crate::draw::scissors(list, rects);
    }

    pub(crate) fn set_blend_factor(&mut self, list: &HostList, factor: Option<&[f32; 4]>) {
        self.blend = factor.copied();
        crate::draw::blend_factor(list, factor);
    }

    pub(crate) fn set_stencil_ref(&mut self, list: &HostList, reference: u32) {
        self.stencil = Some(reference);
        crate::draw::stencil_ref(list, reference);
    }

    pub(crate) fn set_depth_bounds(&mut self, list: &HostList, min: f32, max: f32) {
        self.depth_bounds = Some([min, max]);
        crate::draw::depth_bounds(list, min, max);
    }

    /// `list` is a new host list that continues the title's list (it was
    /// cut at a wait for a memory value, `crate::list::cut`): a new host
    /// list has nothing set, so what the title set so far is set again.
    /// The pipeline, the root signatures and the heaps are set by the next
    /// draw or dispatch (`bind`, which is told here that the host list has
    /// none); root arguments, vertex and index buffers are set by every
    /// draw anyway. The dynamic descriptor slots and the tables made in
    /// them stay: the parts before the cut have not run yet, and they are
    /// given back when the title's list is reset.
    /// shortcut: the render target views are made again from the handles'
    /// descriptors as they are now, not as they were when the title set
    /// the targets (a descriptor rewritten in between names another view).
    pub(crate) fn replay(&mut self, list: &HostList) {
        // (`VICTORY_CUT_TABLES`) The tables made before the cut are made
        // again: their constant views show the earlier host list's scratch
        // memory, filled when that part was submitted and reused once it has
        // run, which may be before this part runs (it waits for a value).
        self.part += 1;
        self.bind_tables = None;
        CUT_TABLES[0].fetch_add(1, Ordering::Relaxed);
        if cut_tables() {
            CUT_TABLES[2].fetch_add(self.fresh_tables.len() as u64, Ordering::Relaxed);
            self.fresh_tables.clear();
        }
        self.host_pipeline = 0;
        self.host_roots = [0; 2];
        self.given = [Vec::new(), Vec::new()];
        self.host_heaps = [0; 2];
        self.host_heaps_set = false;
        if self.topology_set {
            self.set_topology(list, self.topology);
        }
        self.host_targets = None;
        if self.targets_set {
            let handles = std::mem::take(&mut self.target_handles);
            self.set_targets(list, &handles, self.depth_handle);
        }
        if !self.viewports.is_empty() {
            crate::draw::viewports(list, &self.viewports);
        }
        if !self.scissors.is_empty() {
            let rects = std::mem::take(&mut self.scissors);
            self.set_scissors(list, &rects);
        }
        if let Some(factor) = self.blend {
            crate::draw::blend_factor(list, Some(&factor));
        }
        if let Some(reference) = self.stencil {
            crate::draw::stencil_ref(list, reference);
        }
        if let Some([min, max]) = self.depth_bounds {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// The user-data value of a root argument, as translated shaders read
    /// it: a table's byte offset in its heap, a constant's value.
    fn user_value(&self, compute: bool, slot: u8, root: RootType, dword: u32) -> u32 {
        match (self.roots_ref(compute).get(usize::from(slot)), root) {
            (Some(Root::Table(handle)), RootType::Table) => match self.heap_of(*handle) {
                Some(heap) => (handle - heap.start) as u32,
                None => {
                    once!(
                        handle = format_args!("{handle:#x}"),
                        "descriptor table outside the bound heaps"
                    );
                    0
                }
            },
            (Some(Root::Constants(c)), RootType::Constants) => {
                c.get(dword as usize).copied().unwrap_or(0)
            }
            // The host's own ([`Self::host_word`]): no root argument.
            (_, RootType::Other(_)) => 0,
            _ => {
                once!(
                    slot,
                    ?root,
                    "a shader reads a root argument the title did not set"
                );
                0
            }
        }
    }

    /// A user-data dword the host computes for a translated shader
    /// (`victory_shader::emit::USER_MEMORY_BASE`, `USER_VIEW_ADDRESS`).
    fn host_word(
        &self,
        compute: bool,
        kind: u32,
        slot: u8,
        dword: u32,
        memory: Option<&crate::memory::Ready>,
    ) -> u32 {
        use victory_shader::emit::{USER_MEMORY_BASE, USER_ROOT_ADDRESS, USER_VIEW_ADDRESS, USER_VIEW_BIAS};
        if kind == USER_MEMORY_BASE {
            return memory.map_or(0, |m| m.base);
        }
        // All of every group, unless the dispatch says otherwise.
        if kind == victory_shader::emit::USER_DISPATCH_THREADS_X {
            return 0;
        }
        // (`VICTORY_GROUPS_SPLIT`) No groups before, unless a split dispatch says otherwise.
        if kind == victory_shader::emit::USER_GROUP_OFFSET {
            return 0;
        }
        // (Fox T, `VICTORY_PROBE_RAYS`) The structures are empty: never built.
        if kind == victory_shader::emit::USER_BVH_EMPTY {
            let empty = !crate::pipeline::builder_runs();
            if empty {
                PROBE_EMPTY.fetch_add(1, Ordering::Relaxed);
            }
            return u32::from(empty);
        }
        // (Fox T, `VICTORY_NAN_METER`) The program's place in the counts.
        if kind == victory_shader::emit::USER_NAN_SLOT {
            #[cfg(feature = "diagnostics")]
            return crate::nanmeter::slot(self.pipeline, || crate::pipeline::label(self.pipeline as This));
            #[cfg(not(feature = "diagnostics"))]
            return 0;
        }
        if kind == USER_ROOT_ADDRESS || kind == USER_ROOT_ADDRESS + 1 {
            return match self.roots_ref(compute).get(usize::from(slot)) {
                Some(&Root::View(address)) if kind == USER_ROOT_ADDRESS => address as u32,
                Some(&Root::View(address)) => (address >> 32) as u32,
                _ => 0,
            };
        }
        if kind == USER_VIEW_BIAS {
            // The view begins on 16 bytes of the copy the address finds
            // (`root_uav`, `root_srv_table`).
            // shortcut: found again here, not taken from the list's slot.
            return match self.roots_ref(compute).get(usize::from(slot)) {
                Some(&Root::View(address)) => crate::shadow::find(address, 1).map_or(0, |s| {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    ((s.gpu(address) - base) & 15) as u32
                }),
                _ => 0,
            };
        }
        if kind != USER_VIEW_ADDRESS && kind != USER_VIEW_ADDRESS + 1 {
            once!(kind, "a shader reads a host value this build does not know");
            return 0;
        }
        let address = self.view_address(compute, slot, dword);
        if address == 0 {
            // The first few say what lies there instead.
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                let view = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
                    _ => None,
                };
                tracing::warn!(slot, dword, ?view, "a shader takes the address of a buffer view that is not there: it reads 0");
            }
        }
        if kind == USER_VIEW_ADDRESS {
            address as u32
        } else {
            (address >> 32) as u32
        }
    }

    /// The title address the view at dword `dword` of the table in root
    /// slot `slot` starts at, 0 without one.
    fn view_address(&self, compute: bool, slot: u8, dword: u32) -> u64 {
        match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4)
                .and_then(|view| crate::descriptor::host::view_address(&view))
                .unwrap_or(0),
            _ => 0,
        }
    }

    /// For a shader that reads title memory by address
    /// ([`crate::memory`]): its directory, fault notes and view slots,
    /// with the pages made ready of the root views the list has set and of
    /// the views whose addresses it takes (`t`: the ray-tracing structures
    /// it walks).
    fn memory_ready(
        &self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        compute: bool,
        use_: crate::memory::Use,
    ) -> Option<crate::memory::Ready> {
        let heap = match self.heaps[0] {
            0 => None,
            h => crate::descriptor::heap(h as This).host(),
        }?;
        let (mut addresses, mut constants) = (Vec::new(), Vec::new());
        // (What it may write: its root views of unordered access.)
        let written: Vec<u64> = t
            .used
            .iter()
            .filter(|u| u.kind == ResourceType::Uav && u.root == RootType::Descriptor)
            .filter_map(|u| match self.roots_ref(compute).get(usize::from(u.slot)) {
                Some(&Root::View(address)) => Some(address),
                _ => None,
            })
            .collect();
        for root in self.roots_ref(compute) {
            match root {
                // (Of a program that only walks structures, the structures'
                // views below: its root views are constants and tables.)
                Root::View(address) if use_ != crate::memory::Use::Reads => addresses.push(*address),
                Root::Constants(values) => constants.extend_from_slice(values),
                _ => {}
            }
        }
        for u in &t.host.user_data {
            if u.root == RootType::Other(victory_shader::emit::USER_VIEW_ADDRESS) {
                addresses.push(self.view_address(compute, u.slot, u.dword));
            }
        }
        crate::memory::ready(list, heap, &addresses, &written, &constants, use_, t.threads)
    }

    /// The bound heap holding `handle`.
    fn heap_of(&self, handle: u64) -> Option<&'static crate::descriptor::Heap> {
        let find = || {
            self.heaps
                .iter()
                .position(|&h| h != 0 && crate::descriptor::heap(h as This).index(handle).is_some())
        };
        let slot = if self.heap_binding == 0 {
            find()
        } else {
            let key = (self.heap_binding, handle);
            LAST_HEAPS.with(|cache| {
                let [first, second] = cache.get();
                if let Some((_, slot)) = first.filter(|(known, _)| *known == key) {
                    return slot;
                }
                let slot = second
                    .filter(|(known, _)| *known == key)
                    .map_or_else(find, |(_, slot)| slot);
                cache.set([Some((key, slot)), first]);
                slot
            })
        }?;
        // The cache stores only the slot in this binding, never a heap reference.
        Some(crate::descriptor::heap(self.heaps[slot] as This))
    }

    /// Brings the host list up to date for a draw; false if the draw cannot
    /// run on the host.
    fn prepare(&mut self, list: &HostList, indexed: bool) -> bool {
        let ready = self.prepare_for(list, indexed, false);
        #[cfg(feature = "diagnostics")]
        if !ready {
            crate::cover::dropped(self.pipeline as This, "draw: prepare failed", self.targets.first().copied(), None);
        }
        ready
    }

    /// (Fox draw-cost, `crate::cover`) The tables the root arguments of this
    /// kind point at: (root slot, address).
    #[cfg(feature = "diagnostics")]
    fn table_roots(&self, compute: bool) -> Vec<(u8, u64)> {
        self.roots_ref(compute)
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match r {
                Root::Table(a) => Some((i as u8, *a)),
                _ => None,
            })
            .collect()
    }

    /// As [`State::prepare`], for draws (`mesh` false) or mesh dispatches.
    /// As [`State::prepare_for_once`], with a depth plane used before its pass
    /// given its twin's contents first (`VICTORY_PLANE_NOW`), and logged.
    fn prepare_for(&mut self, list: &HostList, indexed: bool, mesh: bool) -> bool {
        #[cfg(feature = "diagnostics")]
        if crate::resource::e5_meter() {
            for (i, &t) in self.targets.iter().enumerate() {
                if crate::resource::e5_stand_in(t as This) {
                    crate::resource::e5_draw(&crate::pipeline::label(self.pipeline as This), i);
                }
            }
        }
        let done = self.prepare_for_once(list, indexed, mesh);
        if done && self.planes_due(list) {
            return self.prepare_for_once(list, indexed, mesh);
        }
        done
    }

    /// (Fox T) After a bind: depth planes this draw or dispatch uses before
    /// their pass. Logged (the first 30, with the pipeline); with
    /// `VICTORY_PLANE_NOW=1` the pass is recorded now and the title's state set
    /// again: true then, and the caller binds anew.
    fn planes_due(&mut self, list: &HostList) -> bool {
        let late = list.take_plane_late();
        if late.is_empty() {
            return false;
        }
        crate::host::PLANE_LATE[0].fetch_add(late.len() as u64, Ordering::Relaxed);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 30 {
            #[cfg(feature = "diagnostics")]
            let pipeline = crate::pipeline::label(self.pipeline as This);
            #[cfg(not(feature = "diagnostics"))]
            let pipeline = "";
            for (depth, _) in &late {
                // SAFETY: a live texture.
                let d = unsafe { depth.texture.GetDesc() };
                tracing::warn!(
                    %pipeline,
                    depth = format_args!("{}x{}x{} format {}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0),
                    now = crate::host::plane_now(),
                    "a depth plane used before the pass that gives it its twin's contents (VICTORY_PLANE_NOW=1: the pass before this use)"
                );
            }
        }
        if !crate::host::plane_now() {
            return false;
        }
        list.planes_now(&late);
        crate::host::PLANE_LATE[1].fetch_add(late.len() as u64, Ordering::Relaxed);
        self.replay(list);
        true
    }

    fn prepare_for_once(&mut self, list: &HostList, indexed: bool, mesh: bool) -> bool {
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_skipped(self.pipeline as This) {
            crate::pipeline::note_work_drop(self.pipeline as This, "skipped by shader hash");
            return false;
        }
        let Some(p) = crate::pipeline::host_pipeline_for(self.pipeline as This, &self.target_formats) else {
            return false;
        };
        if p.compute || p.mesh != mesh {
            once!(mesh, "a draw or mesh dispatch with another kind of pipeline");
            return false;
        }
        if p.rects && self.topology != RECTANGLES {
            // Its geometry stage would turn each triangle into a rectangle.
            once!("a rectangle pipeline drawn with another topology");
        }
        if !self.bind(list, p, false) {
            return false;
        }
        let l = &list.list;
        #[cfg(feature = "diagnostics")]
        let step = LayerStep::begin(list, "vertex and index buffers brought up to date");
        // Vertex buffers the input layout reads.
        let mut views = [D3D12_VERTEX_BUFFER_VIEW::default(); 32];
        let mut count = 0;
        for (slot, (view, &v)) in views.iter_mut().zip(&self.vertex).enumerate() {
            if p.slots & 1 << slot == 0 {
                continue;
            }
            count = slot + 1;
            if v.address == 0 || v.size == 0 {
                continue;
            }
            let Some(shadow) = crate::shadow::find_any(v.address, u64::from(v.size)) else {
                continue;
            };
            #[cfg(feature = "diagnostics")]
            crate::host::refresh_kind(1);
            shadow.refresh(list, v.address, u64::from(v.size));
            *view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: shadow.gpu(v.address),
                SizeInBytes: v.size.min(u32::try_from(shadow.left(v.address)).unwrap_or(u32::MAX)),
                StrideInBytes: v.stride,
            };
        }
        // SAFETY: an open list; the views name live host buffers.
        unsafe {
            if count > 0 {
                l.IASetVertexBuffers(0, Some(&views[..count]));
            }
        }
        if indexed {
            let v = self.index;
            let Some(shadow) = crate::shadow::find_any(v.address, u64::from(v.size)) else {
                return false;
            };
            #[cfg(feature = "diagnostics")]
            crate::host::refresh_kind(2);
            shadow.refresh(list, v.address, u64::from(v.size));
            let view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: shadow.gpu(v.address),
                SizeInBytes: v.size.min(u32::try_from(shadow.left(v.address)).unwrap_or(u32::MAX)),
                Format: DXGI_FORMAT(v.format as i32),
            };
            // SAFETY: an open list; the view names a live host buffer.
            unsafe { l.IASetIndexBuffer(Some(&view)) };
        }
        #[cfg(feature = "diagnostics")]
        drop(step);
        #[cfg(feature = "diagnostics")]
        let step = LayerStep::begin(list, "render targets and depth moved to their states (twins)");
        const RENDER_TARGET: u32 = 0x4;
        for &t in &self.targets {
            crate::list::ensure_state(list, t as This, RENDER_TARGET);
        }
        if self.depth != 0 {
            // A depth texture shaders also write: what they wrote, first.
            list.twin_use(self.depth as This, false, true);
            // A view that writes neither plane keeps the texture readable:
            // the depth read state, together with the shader read states
            // if this draw's shaders read the same texture (the write state
            // put it out of the state those views need, and a move to it
            // and back for every such draw).
            let state = if self.depth_state == DEPTH_READ {
                let (tested, read) = TESTED_DEPTH.get();
                if read && tested == self.depth {
                    DEPTH_READ | SHADER_RESOURCE
                } else {
                    DEPTH_READ
                }
            } else {
                DEPTH_WRITE
            };
            crate::list::ensure_state(list, self.depth as This, state);
        }
        #[cfg(feature = "diagnostics")]
        drop(step);
        true
    }

    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    /// (`VICTORY_BIND_FILTER`) Whether root parameter `param` holds `value`
    /// on the host list; noted as what it holds if not (the caller sets it).
    fn same_root(&mut self, compute: bool, param: u32, value: GivenRoot) -> bool {
        if !bind_filter() {
            if bind_same() == 2 {
                let roots = &mut self.given[usize::from(compute)];
                let p = param as usize;
                if roots.len() <= p {
                    roots.resize(p + 1, GivenRoot::None);
                }
                if roots[p] != value {
                    roots[p] = value;
                    ROOT_DIFFS.set(ROOT_DIFFS.get() + 1);
                }
            }
            return false;
        }
        let roots = &mut self.given[usize::from(compute)];
        let p = param as usize;
        if roots.len() <= p {
            roots.resize(p + 1, GivenRoot::None);
        }
        let same = roots[p] == value;
        if !same {
            roots[p] = value;
        }
        filtered(same);
        same
    }

    /// [`State::same_root`] for root constants given whole.
    fn same_words(&mut self, compute: bool, param: u32, values: &[u32]) -> bool {
        if !bind_filter() {
            if bind_same() == 2 {
                let roots = &mut self.given[usize::from(compute)];
                let p = param as usize;
                if roots.len() <= p {
                    roots.resize(p + 1, GivenRoot::None);
                }
                if !matches!(&roots[p], GivenRoot::Words(w) if w.as_slice() == values) {
                    roots[p] = GivenRoot::Words(values.to_vec());
                    ROOT_DIFFS.set(ROOT_DIFFS.get() + 1);
                }
            }
            return false;
        }
        let roots = &mut self.given[usize::from(compute)];
        let p = param as usize;
        if roots.len() <= p {
            roots.resize(p + 1, GivenRoot::None);
        }
        let same = matches!(&roots[p], GivenRoot::Words(w) if w.as_slice() == values);
        if !same {
            match &mut roots[p] {
                GivenRoot::Words(w) => {
                    w.clear();
                    w.extend_from_slice(values);
                }
                r => *r = GivenRoot::Words(values.to_vec()),
            }
        }
        filtered(same);
        same
    }

    pub(crate) fn bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
        if crate::copykeep::on() {
            crate::copykeep::restore_due(list);
        }
        // (Coder W, diagnostics) Where a bind's time goes (`crate::copystep::BindSplit`).
        #[cfg(feature = "diagnostics")]
        let mut split = crate::copystep::BindSplit::begin();
        #[cfg(feature = "diagnostics")]
        crate::drawmeter::add(crate::drawmeter::C::Binds, 1);
        // Textures picked by index, before anything asks for them.
        #[cfg(feature = "diagnostics")]
        let step = LayerStep::begin(list, "early textures (picked by index)");
        self.early_textures(list, p, compute);
        #[cfg(feature = "diagnostics")]
        split.part(0);
        #[cfg(feature = "diagnostics")]
        drop(step);
        if crate::host::walls_trace() {
            self.walls_census(p, compute);
        }
        // (Fox T, `VICTORY_BIND_SAME`) The same bind as the last one, with
        // nothing changed in the list since: nothing to record.
        let key = if bind_same() != 0 { self.bind_key(list, p, compute) } else { None };
        if let Some(k) = key {
            same_count(0);
            if let Some((last, tested)) = self.last_bind
                && last == k
            {
                same_count(1);
                if bind_same() == 1 {
                    TESTED_DEPTH.set(tested);
                    STORES.set(true);
                    list.twins_written();
                    #[cfg(feature = "diagnostics")]
                    split.part(6);
                    return true;
                }
                // Verify: the whole bind, and what it changed.
                let (copies, dynamic) = (list.deferred_steps(), self.dynamic.len());
                ROOT_DIFFS.set(0);
                #[cfg(feature = "diagnostics")]
                let done = self.bind_rest(list, p, compute, &mut split);
                #[cfg(not(feature = "diagnostics"))]
                let done = self.bind_rest(list, p, compute);
                if list.epoch() != k.epoch {
                    same_count(2);
                }
                if list.deferred_steps() != copies {
                    same_count(3);
                }
                if self.dynamic.len() != dynamic {
                    same_count(4);
                }
                if ROOT_DIFFS.get() != 0 {
                    same_count(5);
                }
                self.remember_bind(list, p, compute, done);
                return done;
            }
        } else if bind_same() != 0 {
            same_count(0);
            same_count(6);
        }
        #[cfg(feature = "diagnostics")]
        let done = self.bind_rest(list, p, compute, &mut split);
        #[cfg(not(feature = "diagnostics"))]
        let done = self.bind_rest(list, p, compute);
        if bind_same() != 0 {
            self.remember_bind(list, p, compute, done);
        }
        done
    }

    /// (Fox T, `VICTORY_BIND_SAME`) After a whole bind: its key as the list
    /// is now (the bind's own changes included), and its tested-depth answer.
    fn remember_bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool, done: bool) {
        self.last_bind = if done { self.bind_key(list, p, compute).map(|k| (k, TESTED_DEPTH.get())) } else { None };
    }

    /// (Fox T, `VICTORY_BIND_SAME`) The key of a bind of `p`, if its work
    /// depends on nothing beyond it: not for programs that read title memory
    /// by address, pick views or buffers from the heap by a computed index,
    /// move 16-bit halves, store through views they pick, feed the stand-in
    /// for the indirect light, or are the structure builder's; nor when the
    /// host list does not hold this pipeline, root signature and heaps.
    fn bind_key(&self, list: &HostList, p: &HostPipeline, compute: bool) -> Option<BindKey> {
        use victory_shader::emit::{SLOT_MEMORY, SLOT_STRIDES, SLOT_TABLE_STRIDES, SLOT_WALK};
        if crate::pipeline::is_builder(self.pipeline as This) || crate::ambient::on() {
            return None;
        }
        if self.host_pipeline != p.pso.as_raw() as usize
            || self.host_roots[usize::from(compute)] != p.root.as_raw() as usize
            || !self.host_heaps_set
            || self.host_heaps != self.heaps
        {
            return None;
        }
        let mut descriptors = 0xcbf2_9ce4_8422_2325u64;
        for stage in &p.stages {
            let t = stage.translated();
            let h = &t.host;
            if h.root_srvs.iter().any(|&s| s == SLOT_MEMORY || s == SLOT_STRIDES || s == SLOT_TABLE_STRIDES)
                || h.root_uavs.contains(&SLOT_WALK)
                || !h.half_views.is_empty()
                || !h.root_indexed_views.is_empty()
                || stage.shader.ambient.is_some()
                || (t.stores && crate::picked::on())
            {
                return None;
            }
            for group in &t.tables.groups {
                if !group.indexed.is_empty() {
                    return None;
                }
                let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(group.slot)) else {
                    mix(&mut descriptors, 0);
                    continue;
                };
                mix(&mut descriptors, table);
                for k in 0..=u64::from(group.max_dword / 8) {
                    let at = table + k * 32;
                    // SAFETY: a descriptor slot in title memory, as `tables` reads it.
                    let words = unsafe { (at as *const [u64; 4]).read_unaligned() };
                    words.iter().for_each(|&w| mix(&mut descriptors, w));
                }
            }
        }
        let mut roots = 0xcbf2_9ce4_8422_2325u64;
        for r in self.roots_ref(compute) {
            match r {
                Root::None => mix(&mut roots, 1),
                Root::Table(a) => {
                    mix(&mut roots, 2);
                    mix(&mut roots, *a);
                }
                Root::Constants(v) => {
                    mix(&mut roots, 3);
                    mix(&mut roots, v.len() as u64);
                    v.iter().for_each(|&w| mix(&mut roots, u64::from(w)));
                }
                Root::View(a) => {
                    mix(&mut roots, 4);
                    mix(&mut roots, *a);
                }
            }
        }
        Some(BindKey {
            epoch: list.epoch(),
            pso: p.pso.as_raw() as usize,
            compute,
            heaps: self.heaps,
            depth: self.depth,
            depth_state: self.depth_state,
            roots,
            descriptors,
        })
    }

    /// The rest of [`State::bind`]: heaps, depth, root signature, pipeline,
    /// and per stage the root arguments, tables and views.
    fn bind_rest(
        &mut self,
        list: &HostList,
        p: &HostPipeline,
        compute: bool,
        #[cfg(feature = "diagnostics")] split: &mut crate::copystep::BindSplit,
    ) -> bool {
        let l = &list.list;
        // A list without a view heap: one of the title's for the views the
        // host itself puts into heap slots.
        if self.heaps[0] == 0
            && p.stages.iter().any(|s| !s.root_uavs.is_empty() || !s.root_srvs.is_empty())
            && let Some(heap) = crate::descriptor::lent_heap()
        {
            once!("a dispatch without a view heap that needs one gets the title's");
            self.heaps[0] = heap;
            if tables_fast() {
                self.heap_binding = next_heap_binding();
                self.entry_generation = 0;
            }
        }
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them, with both a view heap and a sampler heap bound.
        if !self.host_heaps_set || self.host_heaps != self.heaps {
            let mut view_heap: Option<ID3D12DescriptorHeap> = None;
            let mut sampler_heap: Option<ID3D12DescriptorHeap> = None;
            for &h in &self.heaps {
                if h == 0 {
                    continue;
                }
                let title_heap = crate::descriptor::heap(h as This);
                if let Some(host_heap) = title_heap.host() {
                    if title_heap.samplers() {
                        sampler_heap = Some(host_heap.heap.clone());
                    } else {
                        view_heap = Some(host_heap.heap.clone());
                    }
                }
            }
            if view_heap.is_none() {
                view_heap = crate::host::host().and_then(|h| h.fallback_view_heap().cloned());
            }
            if sampler_heap.is_none() {
                sampler_heap = crate::host::host().and_then(|h| h.fallback_sampler_heap().cloned());
            }
            // (`VICTORY_SAME_HOST_HEAPS=1`) Title heaps that come to the
            // host heaps the list has already: nothing to set, and the root signature stays
            // (the tables' places are root constants, which every draw sets again).
            let objs = [
                view_heap.as_ref().map_or(0, |h| h.as_raw() as usize),
                sampler_heap.as_ref().map_or(0, |h| h.as_raw() as usize),
            ];
            if self.host_heaps_set && same_host_heaps() && objs == self.host_heap_objs {
                SAME_HOST_HEAPS.fetch_add(1, Ordering::Relaxed);
            } else {
                let mut heaps: Vec<Option<ID3D12DescriptorHeap>> = Vec::with_capacity(2);
                if let Some(h) = view_heap {
                    list.keep(&h);
                    heaps.push(Some(h));
                }
                if let Some(h) = sampler_heap {
                    list.keep(&h);
                    heaps.push(Some(h));
                }
                if !heaps.is_empty() {
                    // SAFETY: an open list and shader-visible heaps.
                    unsafe { l.SetDescriptorHeaps(&heaps) };
                }
                HEAPS_SET.fetch_add(1, Ordering::Relaxed);
                self.host_heap_objs = objs;
                self.host_roots = [0; 2];
            }
            self.host_heaps = self.heaps;
            self.host_heaps_set = true;
            let (set, same) = (HEAPS_SET.load(Ordering::Relaxed), SAME_HOST_HEAPS.load(Ordering::Relaxed));
            if (set + same) % 65_536 == 0 {
                tracing::info!(
                    "title heap changes so far: {}, host heaps set {set}, left as they were {same} (VICTORY_SAME_HOST_HEAPS {})",
                    set + same,
                    if same_host_heaps() { "on" } else { "off" }
                );
            }
        }
        // The depth target a draw only tests, for the views of it that the
        // draw's shaders read (`readable`).
        let tested = if !compute && self.depth_state == DEPTH_READ {
            self.depth
        } else {
            0
        };
        TESTED_DEPTH.set((tested, false));
        let root = p.root.as_raw() as usize;
        if self.host_roots[usize::from(compute)] != root {
            // (`VICTORY_BIND_FILTER`) The host list's root arguments of this kind are gone.
            self.given[usize::from(compute)].clear();
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
            self.host_roots[usize::from(compute)] = root;
        }
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        #[cfg(feature = "diagnostics")]
        split.part(1);
        if self.host_pipeline != p.pso.as_raw() as usize {
            // SAFETY: an open list and a live pipeline.
            unsafe { l.SetPipelineState(&p.pso) };
            self.host_pipeline = p.pso.as_raw() as usize;
            // The title may release the pipeline before it submits the list.
            list.bind_pipeline(&p.name, &p.pso, &p.root);
        }
        for stage in &p.stages {
            let t = stage.translated();
            STORES.set(t.stores);
            // The table places this stage moves
            // 16-bit halves through.
            HALF_PLACES.with_borrow_mut(|h| {
                h.clear();
                h.extend_from_slice(&t.host.half_views);
            });
            if !t.host.half_views.is_empty() {
                note_half_views(&p.name, &stage.shader.hash, &t.host.half_views);
            }
            if t.stores && crate::picked::on() && crate::picked::picks(&stage.shader, &t.picks) {
                crate::picked::runs_in(list);
            }
            #[cfg(feature = "diagnostics")]
            split.part(2);
            // (Fox T, `VICTORY_PASS_TIMES`) Timed by its parts (`readable`): the
            // rest of it is in the gaps.
            let made = self.tables(list, &t.tables, compute);
            #[cfg(feature = "diagnostics")]
            split.part(3);
            STORES.set(true);
            if made.iter().any(|m| m.1 == u32::MAX) {
                once!("a draw whose descriptor table found no free slots is dropped");
                #[cfg(feature = "diagnostics")]
                crate::cover::dropped(
                    self.pipeline as This,
                    "no free table slots",
                    if compute { None } else { self.targets.first().copied() },
                    Some((p, &self.table_roots(compute))),
                );
                return false;
            }
            if stage.shader.ambient.is_some() {
                self.ambient_tables.clear();
                self.ambient_tables.extend(made.iter().copied());
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = (t.stores || !write_skip())
                && !crate::pipeline::builder_quarantined(self.pipeline as This);
            // Title memory by address: what the shader finds it by.
            let memory = if t.host.root_srvs.contains(&victory_shader::emit::SLOT_MEMORY) {
                // Only through a store by address: what it stores through
                // views is declared with them.
                let use_ = if crate::pipeline::is_builder(self.pipeline as This) || writes && t.stores_by_address {
                    crate::memory::Use::Builds { back: writes }
                } else {
                    crate::memory::Use::Reads
                };
                #[cfg(feature = "diagnostics")]
                let step = LayerStep::begin(list, "title memory by address made ready");
                let ready = self.memory_ready(list, t, compute, use_);
                #[cfg(feature = "diagnostics")]
                drop(step);
                let Some(ready) = ready else {
                    once!("a shader that reads title memory by address without a view heap to hold its views: the draw is dropped");
                    return false;
                };
                Some(ready)
            } else {
                None
            };
            if let Some((param, dwords)) = stage.user_data {
                // (A root signature holds 64 dwords.)
                let mut room = [0u32; 64];
                let mut more = Vec::new();
                let values: &mut [u32] = match room.get_mut(..dwords as usize) {
                    Some(values) => values,
                    None => {
                        more.resize(dwords as usize, 0);
                        &mut more
                    }
                };
                for u in &t.host.user_data {
                    if let RootType::Other(kind) = u.root {
                        values[u.index as usize] =
                            self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                        continue;
                    }
                    let fresh = made
                        .iter()
                        .find(|m| m.0 == u.slot && u.root == RootType::Table);
                    values[u.index as usize] = match fresh {
                        Some(&(_, offset)) => offset,
                        None => self.user_value(compute, u.slot, u.root, u.dword),
                    };
                }
                #[cfg(feature = "diagnostics")]
                {
                    self.user.clear();
                    self.user.extend_from_slice(values);
                }
                if !self.same_words(compute, param, values) {
                    // SAFETY: an open list; `values` covers the parameter.
                    unsafe {
                        if compute {
                            l.SetComputeRoot32BitConstants(param, dwords, values.as_ptr().cast(), 0);
                        } else {
                            l.SetGraphicsRoot32BitConstants(param, dwords, values.as_ptr().cast(), 0);
                        }
                    }
                }
            }
            #[cfg(feature = "diagnostics")]
            split.part(4);
            #[cfg(feature = "diagnostics")]
            let step = LayerStep::begin(list, "root views (buffers brought up to date)");
            for (views, srv) in [(&stage.root_cbvs, false), (&stage.root_srvs, true)] {
                for &(slot, param) in views {
                    if srv && slot == victory_shader::emit::SLOT_MEMORY {
                        // Ours: the directory of title memory by address.
                        if let Some(m) = &memory {
                            // SAFETY: an open list; the directory lives as
                            // long as the process and the list holds it.
                            if !self.same_root(compute, param, GivenRoot::View(1, m.directory)) {
                                unsafe {
                                    if compute {
                                        l.SetComputeRootShaderResourceView(param, m.directory);
                                    } else {
                                        l.SetGraphicsRootShaderResourceView(param, m.directory);
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if srv && slot == victory_shader::emit::SLOT_STRIDES {
                        // Ours, not the title's: the shader picks buffers
                        // from the view heap by an index it computes.
                        match self.heap_buffers(list) {
                            // SAFETY: an open list; the table lives as long
                            // as the heap the list holds.
                            Some(gpu) => unsafe {
                                if compute {
                                    l.SetComputeRootShaderResourceView(param, gpu);
                                } else {
                                    l.SetGraphicsRootShaderResourceView(param, gpu);
                                }
                            },
                            None => once!("a shader picks buffers from a view heap that is not set"),
                        }
                        continue;
                    }
                    if srv && slot == victory_shader::emit::SLOT_TABLE_STRIDES {
                        // Ours: the shader inspects typed view kinds for its
                        // descriptor tables only (already mirrored by `tables`),
                        // so bind the strides buffer without sweeping the heap.
                        match self.heap_strides(list) {
                            // SAFETY: an open list; the table lives as long
                            // as the heap the list holds.
                            Some(gpu) => unsafe {
                                if compute {
                                    l.SetComputeRootShaderResourceView(param, gpu);
                                } else {
                                    l.SetGraphicsRootShaderResourceView(param, gpu);
                                }
                            },
                            None => once!("a shader inspects table view kinds without a view heap set"),
                        }
                        continue;
                    }
                    let tabled = srv && crate::pipeline::host::bounded_root_srvs();
                    let Some(&Root::View(address)) = self.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "a shader reads a root view the title did not set");
                        // A table left unset is undefined: a null view.
                        if tabled && !self.root_srv_table(list, None, param, compute, false) {
                            return false;
                        }
                        continue;
                    };
                    // The shader adds the bytes a raw view begins early by.
                    let biased = srv
                        && t.host.user_data.iter().any(|u| {
                            u.slot == slot
                                && u.root == RootType::Other(victory_shader::emit::USER_VIEW_BIAS)
                        });
                    if tabled {
                        if !self.root_srv_table(list, Some(address), param, compute, biased) {
                            return false;
                        }
                        continue;
                    }
                    let Some(mut gpu) = self.root_view_memo(list, address, srv) else {
                        continue;
                    };
                    if biased {
                        gpu -= u64::from(self.host_word(
                            compute,
                            victory_shader::emit::USER_VIEW_BIAS,
                            slot,
                            0,
                            None,
                        ));
                    }
                    if self.same_root(compute, param, GivenRoot::View(u8::from(srv), gpu)) {
                        continue;
                    }
                    // SAFETY: an open list; the address is in live memory.
                    unsafe {
                        match (compute, srv) {
                            (false, false) => l.SetGraphicsRootConstantBufferView(param, gpu),
                            (false, true) => l.SetGraphicsRootShaderResourceView(param, gpu),
                            (true, false) => l.SetComputeRootConstantBufferView(param, gpu),
                            (true, true) => l.SetComputeRootShaderResourceView(param, gpu),
                        }
                    }
                }
            }
            for &(slot, param) in &stage.root_uavs {
                // (Fox T, `VICTORY_NAN_METER`) Ours: where NaNs are counted.
                #[cfg(feature = "diagnostics")]
                if slot == victory_shader::emit::SLOT_NAN {
                    if let Some(at) = crate::nanmeter::address() {
                        // SAFETY: an open list; the buffer lives as long as the process.
                        unsafe {
                            if compute {
                                l.SetComputeRootUnorderedAccessView(param, at);
                            } else {
                                l.SetGraphicsRootUnorderedAccessView(param, at);
                            }
                        }
                    }
                    continue;
                }
                // (Fox T, `VICTORY_BVH_WALK`) Ours: where node tests are counted.
                #[cfg(feature = "diagnostics")]
                if slot == victory_shader::emit::SLOT_WALK {
                    if let Some(at) = crate::host::walk::address() {
                        // SAFETY: an open list; the buffer lives as long as the process.
                        unsafe {
                            if compute {
                                l.SetComputeRootUnorderedAccessView(param, at);
                            } else {
                                l.SetGraphicsRootUnorderedAccessView(param, at);
                            }
                        }
                    }
                    continue;
                }
                if slot == victory_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the buffer lives as long as
                        // the process and the list holds it.
                        unsafe {
                            if compute {
                                l.SetComputeRootUnorderedAccessView(param, m.faults);
                            } else {
                                l.SetGraphicsRootUnorderedAccessView(param, m.faults);
                            }
                        }
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address)) => Some(address),
                    _ => {
                        once!(slot, "a shader writes through a root view the title did not set");
                        None
                    }
                };
                if !self.root_uav(list, address, param, compute, writes) {
                    return false;
                }
            }
            #[cfg(feature = "diagnostics")]
            drop(step);
            #[cfg(feature = "diagnostics")]
            split.part(5);
        }
        // Depth textures it writes through unordered access: their colour
        // twins hold what they lack from here on.
        list.twins_written();
        #[cfg(feature = "diagnostics")]
        split.part(6);
        true
    }

    /// Binds a root UAV: a raw unordered access view of the title buffer's
    /// host copy from `address` on, as a one-view table (a null view
    /// without an address, without a host copy shaders can write, or at an
    /// address not on 16 bytes), or as a root descriptor with
    /// `VICTORY_ROOT_SRV_DIRECT=1` (the dispatch is dropped then if there
    /// is nothing to bind). With `writes`, what the shader stored is copied
    /// back into title memory when the list has run. False if the draw
    /// must be dropped.
    /// shortcut: a root view has no size: the view, the refresh and the
    /// copy back cover all that is left of the title's buffer
    /// (`VICTORY_ROOT_UAV_MB` sets a limit for all three).
    fn root_uav(
        &mut self,
        list: &HostList,
        address: Option<u64>,
        param: u32,
        compute: bool,
        writes: bool,
    ) -> bool {
        const UNORDERED: i32 = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0;
        static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let limit = *LIMIT.get_or_init(|| {
            victory_core::env::var("VICTORY_ROOT_UAV_MB")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .map_or(u64::MAX, |mb| mb << 20)
        });
        let find = |a: u64| {
            let s = crate::shadow::find(a, 1)?;
            // SAFETY: a live buffer.
            let flags = unsafe { s.buffer.GetDesc() }.Flags;
            if flags.0 & UNORDERED == 0 {
                once!("a root UAV of a buffer whose host copy shaders cannot write");
                return None;
            }
            Some(s)
        };
        #[cfg(feature = "diagnostics")]
        let pipeline = self.pipeline;
        let ready = |a: u64, s: &std::sync::Arc<crate::shadow::Shadow>| {
            let len = s.left(a).min(limit);
            #[cfg(feature = "diagnostics")]
            crate::host::refresh_kind(3);
            s.refresh(list, a, len);
            if writes {
                #[cfg(feature = "diagnostics")]
                crate::host::wide_write(a, len, pipeline);
                s.gpu_writes(list, a, len);
            }
        };
        if !crate::pipeline::host::bounded_root_srvs() {
            let Some((a, s)) = address.and_then(|a| Some((a, find(a)?))) else {
                once!("a root UAV with nothing to bind: the draw is dropped");
                return false;
            };
            ready(a, &s);
            // From the 16 bytes below: the shader adds the rest.
            // SAFETY: a live buffer.
            let base = unsafe { s.buffer.GetGPUVirtualAddress() };
            let gpu = base + ((s.gpu(a) - base) & !15);
            // SAFETY: an open list; the address is in a live buffer.
            unsafe {
                if compute {
                    list.list.SetComputeRootUnorderedAccessView(param, gpu);
                } else {
                    list.list.SetGraphicsRootUnorderedAccessView(param, gpu);
                }
            }
            return true;
        }
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("a root UAV without a bound view heap: the draw is dropped");
            return false;
        };
        let key = (std::ptr::from_ref(heap) as usize, address.unwrap_or(0));
        let (index, shadow) = match self.root_uav_slots.get(&key) {
            Some((index, shadow)) => (*index, address.zip(shadow.clone())),
            None => {
                let shadow = address.and_then(|a| find(a).map(|s| (a, s)));
                let Some(index) = host.dynamic(1).or_else(|| {
                    crate::host::settle_for_fence();
                    host.dynamic(1)
                }) else {
                    return false;
                };
                self.dynamic.push((key.0, host.id(), index, 1));
                if let Some((a, s)) = &shadow {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    let offset = s.gpu(*a) - base;
                    // Raw views start on 16 bytes: from the 16 bytes
                    // below, and the shader adds the rest to its offsets
                    // (`victory_shader::emit::USER_VIEW_BIAS`). (An address
                    // not on 16 bytes got a null view at first: the
                    // builder's counters are at such addresses.)
                    let bias = offset & 15;
                    host.raw_uav_at(index, &s.buffer, offset - bias, s.left(*a).min(limit) + bias);
                }
                if shadow.is_none() {
                    host.null_raw_uav_at(index);
                }
                self.root_uav_slots
                    .insert(key, (index, shadow.as_ref().map(|(_, s)| s.clone())));
                (index, shadow)
            }
        };
        if let Some((a, s)) = &shadow
            && !self.root_ready_memo(list, (*a, 3 + u8::from(writes)), |_| ready(*a, s))
        {
            ready(*a, s);
        }
        let handle = host.gpu_handle(index);
        if self.same_root(compute, param, GivenRoot::Table(handle.ptr)) {
            return true;
        }
        // SAFETY: an open list; the slot is in the bound view heap.
        unsafe {
            if compute {
                list.list.SetComputeRootDescriptorTable(param, handle);
            } else {
                list.list.SetGraphicsRootDescriptorTable(param, handle);
            }
        }
        true
    }

    /// Binds a root SRV as a one-view table
    /// ([`crate::pipeline::host::bounded_root_srvs`]): a raw view of the
    /// title buffer's host copy from `address` to the copy's end, or a null
    /// view (no address, no host copy, or an address not on 16 bytes). One
    /// dynamic slot per address per list, given back with the list's
    /// others. False if no slot could be had or no view heap is bound.
    fn root_srv_table(
        &mut self,
        list: &HostList,
        address: Option<u64>,
        param: u32,
        compute: bool,
        biased: bool,
    ) -> bool {
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("a root SRV without a bound view heap: the draw is dropped");
            return false;
        };
        // A view that begins early is another view than one that does not
        // (title addresses stay below bit 63).
        let key = (
            std::ptr::from_ref(heap) as usize,
            address.unwrap_or(0) | u64::from(biased) << 63,
        );
        let (index, shadow) = match self.root_srv_slots.get(&key) {
            Some((index, shadow)) => (*index, address.zip(shadow.clone())),
            None => {
                let shadow = address.and_then(|a| crate::shadow::find(a, 1).map(|s| (a, s)));
                let Some(index) = host.dynamic(1).or_else(|| {
                    crate::host::settle_for_fence();
                    host.dynamic(1)
                }) else {
                    return false;
                };
                self.dynamic.push((key.0, host.id(), index, 1));
                self.root_srv_slots
                    .insert(key, (index, shadow.as_ref().map(|(_, s)| s.clone())));
                match &shadow {
                    Some((a, s)) => {
                        // SAFETY: a live buffer.
                        let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                        let offset = s.gpu(*a) - base;
                        if biased {
                            // From the 16 bytes below; the shader adds the
                            // rest (`victory_shader::emit::USER_VIEW_BIAS`).
                            let bias = offset & 15;
                            host.raw_at(index, &s.buffer, offset - bias, s.left(*a) + bias);
                        } else if offset.is_multiple_of(16) {
                            host.raw_at(index, &s.buffer, offset, s.left(*a));
                        } else {
                            // Raw views start on 16 bytes; one from the
                            // aligned start would shift every read.
                            once!(
                                address = format_args!("{a:#x}"),
                                "a root SRV not on 16 bytes reads zeros"
                            );
                            host.null_raw_at(index);
                        }
                    }
                    None => host.null_raw_at(index),
                }
                (index, shadow)
            }
        };
        // As for root descriptors (`root_view`): all that is left of the
        // buffer is brought up to date. The first 1 MiB only left what lay
        // past it stale (most mesh vertex streams reach further).
        #[cfg(feature = "diagnostics")]
        crate::host::refresh_kind(4);
        if let Some((a, s)) = &shadow
            && !self.root_ready_memo(list, (*a, 2), |list| s.refresh(list, *a, s.left(*a)))
        {
            s.refresh(list, *a, s.left(*a));
        }
        let handle = host.gpu_handle(index);
        if self.same_root(compute, param, GivenRoot::Table(handle.ptr)) {
            return true;
        }
        // SAFETY: an open list; the slot is in the bound view heap.
        unsafe {
            if compute {
                list.list.SetComputeRootDescriptorTable(param, handle);
            } else {
                list.list.SetGraphicsRootDescriptorTable(param, handle);
            }
        }
        true
    }

    /// For a shader that picks buffers from the view heap by an index it
    /// computes (SM 6.6 dynamic resources): the GPU address of the heap's
    /// table of element strides, with every buffer view of the heap given
    /// its host slot and its memory brought up to date when `list` is
    /// submitted. Tables tell us which views a draw reads; nothing tells
    /// us which of the heap's a computed index names, so all of them are
    /// made ready, once per list.
    /// shortcut: the buffers are read, not written: what such a shader
    /// writes through a picked unordered access view stays in the host
    /// copy. A list refreshes them where it first runs such a shader;
    /// title writes recorded later in the same list are not seen.
    fn heap_buffers(&self, list: &HostList) -> Option<u64> {
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        // Stride buffers have aligned GPU addresses. Tag the list key so it
        // is distinct from aligned guest resource pointers.
        if !list.first_use(gpu as usize | 1) {
            return Some(gpu);
        }
        // The list may outlive the title's heap object, which owns the table.
        if let Some(buffer) = host.strides_buffer() {
            list.keep(buffer);
        }
        // The pass itself once per frame: per list it ran up to 51 times a
        // frame over 81,000 views and 4,100 host copies, 18 s of every
        // frame (2026-11-24, run 11).
        // shortcut: what the title writes into such buffers between lists
        // of one frame is seen a frame late.
        let frame = crate::frame::current();
        // (`VICTORY_THIN_UPLOAD_ORDER`, `VICTORY_THIN_HEAP_ORDER`) Begun
        // before the frame's pass is marked as done, so a submission whose
        // lists were translated after that waits for it: what the pass
        // records goes in a list of its own, which runs ahead of the next
        // submission's lists (`crate::texture::hoist`).
        let ordered = if host.buffer_frame.load(Ordering::Relaxed) != frame { crate::texture::hoist::begin() } else { None };
        if host.buffer_frame.swap(frame, Ordering::Relaxed) == frame {
            return Some(gpu);
        }
        let started = std::time::Instant::now();
        let mut stage = crate::timeline::span("the heap pass: begun, or done here");
        let pass_list = ordered.as_ref().and_then(crate::texture::hoist::Pass::list);
        let buffers_list = pass_list.filter(|_| crate::host::heap_order::on()).unwrap_or(list);
        let textures_list = pass_list.filter(|_| crate::texture::hoist::on()).unwrap_or(list);
        let counted = !std::ptr::eq(buffers_list, list);
        if crate::host::aside::on() {
            let at = std::ptr::from_ref(heap) as usize;
            buffers_list.refreshes_coming(move || {
                let found = crate::descriptor::with_heap(at, |heap| {
                    // The list retains the original stride buffer. A newly
                    // allocated heap at the same CPU address has another one.
                    heap.host().filter(|h| h.strides_gpu() == Some(gpu)).map(|h| heap_buffer_pass(heap, h, frame))
                })
                .flatten()
                .unwrap_or_default();
                if counted {
                    crate::texture::hoist::refreshed(found.len());
                }
                found
            });
        } else {
            let found = heap_buffer_pass(heap, host, frame);
            if counted {
                crate::texture::hoist::refreshed(found.len());
            }
            for (shadow, from, to) in found {
                #[cfg(feature = "diagnostics")]
                crate::host::refresh_kind(5);
                shadow.refresh(buffers_list, from, to - from);
            }
        }
        #[cfg(feature = "diagnostics")]
        let refreshed = std::time::Instant::now();
        stage.next("the heap pass: textures");
        let _ = self.heap_textures(textures_list, heap, host, None);
        // (The pass list waits for the next submission.)
        drop(ordered);
        stage.end();
        #[cfg(feature = "diagnostics")]
        HEAP_SPLIT[2].fetch_add(refreshed.elapsed().as_nanos() as u64, Ordering::Relaxed);
        HEAP_BUFFER_PASSES.fetch_add(1, Ordering::Relaxed);
        HEAP_BUFFER_MICROS.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        Some(gpu)
    }

    /// The GPU address of the bound view heap's stride/kind table without
    /// running the bindless heap buffer/texture sweep (for shaders that only
    /// inspect descriptors already mirrored via their descriptor tables).
    fn heap_strides(&self, list: &HostList) -> Option<u64> {
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        // Tag bit 1 (distinct from `heap_buffers`'s `| 1` and aligned guest pointers).
        if list.first_use(gpu as usize | 2)
            && let Some(buffer) = host.strides_buffer()
        {
            list.keep(buffer);
        }
        Some(gpu)
    }

    /// Ensures textures claimed by background copy-queue uploads
    /// (`VICTORY_UPLOAD_AHEAD=1`) or deferred behind the `neutral()` gray
    /// stand-in (`VICTORY_SHOW_AFTER=1` / `shows_other`) have finished
    /// uploading and flipped to their real descriptors before a one-shot
    /// decoration bake draw samples them.
    fn flush_for_bake(
        &self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        mut sync: Option<&mut BakeSync>,
    ) {
        static RESCUED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
        let drained = crate::texture::ahead::drain();
        let mut settled = false;
        let mut flipped = 0usize;
        for _ in 0..4 {
            let need_settle = host.needs_gpu_settle_for_bake();
            if need_settle {
                settled = true;
                crate::host::settle_for_fence();
            }
            flipped += host.texture_views_remade();
            flipped += host.texture_slots_flip();
            if !need_settle || !host.needs_gpu_settle_for_bake() {
                break;
            }
        }
        let pending = host.take_pending_list_flips();
        let mut promoted = 0usize;
        if !pending.is_empty() {
            let this_list = (std::ptr::from_ref(list) as usize, list.epoch());
            let sampled = UsedResource {
                kind: ResourceType::Srv,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 8,
                user_data: 0,
                slot: 0,
            };
            for item in pending {
                let (origin, index, handle, key) = (item.origin, item.index(), item.handle(), item.key());
                if !host.slot_still_at(handle, key) {
                    continue;
                }
                let Some(view) = crate::descriptor::view(handle) else {
                    continue;
                };
                if let View::Placed(_, resource, desc) = &view {
                    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                    let len = crate::resource::placed_bytes(resource).unwrap_or(1);
                    if crate::texture::mapped_bytes(address as *const u8, len as usize) == 0 {
                        host.restore_pending_list_flip(item);
                        continue;
                    }
                }
                if sync.is_some() || origin != this_list {
                    let placed = crate::descriptor::host::placed_texture(&view);
                    if let Some(&View::Shader(resource, _)) = placed.as_ref().or(Some(&view)) {
                        let resource = resource as This;
                        let texture = crate::resource::host_resource(resource);
                        let title_fills = texture.is_some_and(crate::texture::title_written);
                        let first = match (&placed, &view) {
                            (Some(_), View::Placed(_, _, desc)) => crate::resource::first_mip(desc),
                            _ => 0,
                        };
                        if let (Some(sync), Some(copy)) = (sync.as_deref_mut(), crate::resource::host_copy(resource)) {
                            sync.keep.push(copy);
                        }
                        // (C3, `VICTORY_BAKE_DELTA=1`) The real cause of the bake
                        // uploads (run-119: 6,584 a 5 s, 2.5 GB, only 46 of a clean
                        // staging): with a synchronous bake every slot waiting to
                        // be shown after its list ran was read again and uploaded
                        // whole into the bake's list, its staging made anew, without
                        // the `unchanged` look. Now a texture whose host copy holds
                        // exactly what its memory holds now (`unchanged`: the whole
                        // memory digested, set only once the upload's list was
                        // submitted) is not, once submitted work has been settled
                        // (that upload has then run on the card before the bake).
                        let held_already = sync.is_some()
                            && title_fills
                            && crate::texture::bake_delta_on()
                            && !crate::texture::ahead::there(resource)
                            && crate::texture::unchanged(resource, first);
                        if held_already {
                            if !settled {
                                settled = true;
                                crate::host::settle_for_fence();
                            }
                            crate::texture::BAKE_SKIPPED[2].fetch_add(1, Ordering::Relaxed);
                        }
                        if title_fills
                            && !held_already
                            && !crate::texture::ahead::there(resource)
                            && (sync.is_some() || !crate::texture::unchanged(resource, first))
                        {
                            let was_staged = crate::texture::is_staged(resource);
                            let _ = crate::residency::take_staging_deferred();
                            readable(list, sampled.kind, &view, 0);
                            let failed = crate::residency::take_staging_deferred() || crate::residency::upload_refused();
                            if !was_staged {
                                crate::texture::unstage(resource);
                            }
                            if failed {
                                host.restore_pending_list_flip(item);
                                continue;
                            }
                        }
                    }
                }
                if let Some(sync) = sync.as_deref_mut() {
                    sync.publish.push((index, handle, key));
                } else {
                    let _ = host.mirror(index, handle, true);
                }
                promoted += 1;
            }
        }
        if drained > 0 || settled || flipped > 0 || promoted > 0 {
            let n = RESCUED[0].fetch_add(1, Ordering::Relaxed) + 1;
            let all_drained = RESCUED[1].fetch_add(drained as u64, Ordering::Relaxed) + drained as u64;
            let all_flipped = RESCUED[2].fetch_add(flipped as u64, Ordering::Relaxed) + flipped as u64;
            let all_promoted = RESCUED[3].fetch_add(promoted as u64, Ordering::Relaxed) + promoted as u64;
            if n.is_power_of_two() {
                tracing::info!(
                    frame = crate::frame::current(),
                    flushes = n,
                    drained_ahead = all_drained,
                    flipped = all_flipped,
                    promoted_from_lists = all_promoted,
                    settled,
                    "flushed deferred texture stand-ins before decoration bake"
                );
            }
        }
    }

    /// Whether a graphics draw is a one-shot texture compositor / decoration
    /// bake whose bindless texture inputs must be flushed and up to date
    /// before recording the draw. Matches known bake pixel/geometry shaders
    /// and structurally detects depth-less 4+ MRT square atlas bakes
    /// (`>= 512x512`) so unseen NPC/head/clothing shader permutations never
    /// bake `neutral()` or `null` stand-ins into permanent ped textures.
    fn is_bake_draw(&self, p: &HostPipeline) -> bool {
        if p.stages.iter().any(|s| {
            let h = s.shader.hash.as_str();
            BAKE_PIXEL_SHADERS.contains(&h) || BAKE_GEOMETRY_SHADERS.contains(&h)
        }) {
            return true;
        }
        self.depth == 0
            && self.targets.len() >= 4
            && self
                .targets
                .first()
                .and_then(|&t| crate::resource::texture_kind(t as This))
                .is_some_and(|(w, h, _)| w >= 512 && w == u64::from(h))
    }

    /// Runs the pass that uploads textures picked by index
    /// ([`State::heap_textures`]) where nothing has asked for it yet
    /// ([`early_budgets`]): once a frame for a few milliseconds, at the
    /// frame's first draw with a view heap set, and with a larger budget
    /// of its own before every draw whose pixel shader is one of the
    /// title's bake programs. For decoration bakes, uploads run synchronously
    /// on a dedicated internal command list and descriptors are published only
    /// after the GPU copy finishes so concurrent `VICTORY_THIN=1` lists can
    /// never submit a bake draw ahead of its texture uploads.
    fn early_textures(&self, list: &HostList, p: &HostPipeline, compute: bool) {
        let (early_ms, bake_ms) = early_budgets();
        if compute || (early_ms == 0 && bake_ms == 0) {
            return;
        }
        let is_bake = bake_ms > 0 && self.is_bake_draw(p);
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        // The milliseconds this frame's bake draws have taken so far: a
        // frame has several, and together they get `bake_ms`.
        static BAKED_MS: AtomicU64 = AtomicU64::new(0);
        let frame = crate::frame::current();
        let first = FRAME.swap(frame, Ordering::Relaxed) != frame;
        if first {
            BAKED_MS.store(0, Ordering::Relaxed);
        }
        if !is_bake && !(first && early_ms > 0) {
            return;
        }
        let Some(heap) = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())
        else {
            return;
        };
        let Some(host) = heap.host() else {
            return;
        };
        if is_bake {
            let began = std::time::Instant::now();
            let mut bake_slot = BAKE_UPLOAD.lock().unwrap_or_else(|e| e.into_inner());
            let gpu = crate::host::host();
            if bake_slot.is_none()
                && let Some(gpu) = gpu
            {
                match gpu.new_list() {
                    Ok(upload_list) => *bake_slot = Some(BakeList(upload_list)),
                    Err(e) => tracing::warn!(error = %e, "no host list for synchronous bake uploads"),
                }
            }
            let exact = bake_exact();
            if let (Some(gpu), Some(BakeList(bake_list))) = (gpu, bake_slot.as_ref()) {
                let mut sync = BakeSync { publish: Vec::new(), keep: Vec::new() };
                crate::texture::BAKING.set(exact);
                self.flush_for_bake(bake_list, host, Some(&mut sync));
                let left = bake_ms.saturating_sub(BAKED_MS.load(Ordering::Relaxed));
                let run_pass = left > 0
                    && (first
                        || !exact
                        || {
                            let (writes, noted) = host.texture_news();
                            noted || BAKE_SERVED.load(Ordering::Relaxed) != writes + 1
                        });
                let mut served = false;
                if run_pass {
                    let n = EARLY_TEXTURE_PASSES[1].fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_power_of_two() {
                        let [slots, due, ..] = HEAP_TEXTURES_QUEUE.each_ref().map(|c| c.load(Ordering::Relaxed));
                        tracing::info!(
                            frame,
                            bakes = n,
                            queued_at_the_last_pass = slots,
                            due_at_the_last_pass = due,
                            uploaded_so_far = HEAP_TEXTURES.load(Ordering::Relaxed),
                            "a draw of the title's decoration bake: textures picked by index are uploaded synchronously first (VICTORY_BAKE_TEXTURES_MS=0: not)"
                        );
                    }
                    BAKE_SERVED.store(0, Ordering::Relaxed);
                    PASS_BUDGET.set(Some((left, 2 << 30, true)));
                    served = self.heap_textures(bake_list, heap, host, Some(&mut sync));
                    PASS_BUDGET.set(None);
                }
                crate::texture::BAKING.set(false);
                if bake_list.has_recorded_work() {
                    bake_list.close();
                    gpu.execute_sync_internal(bake_list);
                    bake_list.reset();
                } else if !sync.publish.is_empty() {
                    crate::host::settle_for_fence();
                }
                for (index, handle, key) in sync.publish {
                    let _ = host.publish_uploaded_slot(index, handle, key);
                }
                host.texture_views_remade();
                host.texture_slots_flip();
                drop(sync.keep);
                if run_pass && served && exact {
                    BAKE_SERVED.store(host.texture_news().0 + 1, Ordering::Relaxed);
                }
                BAKED_MS.fetch_add(began.elapsed().as_millis() as u64, Ordering::Relaxed);
                return;
            }
            // Fallback when no host GPU list can be created (e.g. headless tests).
            crate::texture::BAKING.set(exact);
            self.flush_for_bake(list, host, None);
            crate::texture::BAKING.set(false);
            let left = bake_ms.saturating_sub(BAKED_MS.load(Ordering::Relaxed));
            if left == 0 {
                return;
            }
            if !first && exact {
                let (writes, noted) = host.texture_news();
                if !noted && BAKE_SERVED.load(Ordering::Relaxed) == writes + 1 {
                    return;
                }
            }
            EARLY_TEXTURE_PASSES[1].fetch_add(1, Ordering::Relaxed);
            PASS_BUDGET.set(Some((left, 2 << 30, true)));
            crate::texture::BAKING.set(exact);
            let _ = self.heap_textures(list, heap, host, None);
            crate::texture::BAKING.set(false);
            PASS_BUDGET.set(None);
            BAKED_MS.fetch_add(began.elapsed().as_millis() as u64, Ordering::Relaxed);
            return;
        }
        let budget = if first && early_ms > 0 {
            (early_ms, 64 << 20)
        } else {
            return;
        };
        EARLY_TEXTURE_PASSES[0].fetch_add(1, Ordering::Relaxed);
        PASS_BUDGET.set(Some((budget.0, budget.1, false)));
        // (`VICTORY_THIN_UPLOAD_ORDER`) Into a pass list, as the heap pass's
        // textures ([`State::heap_buffers`]).
        let ordered = crate::texture::hoist::on().then(crate::texture::hoist::begin).flatten();
        let pass_list = ordered.as_ref().and_then(crate::texture::hoist::Pass::list).unwrap_or(list);
        let _ = self.heap_textures(pass_list, heap, host, None);
        drop(ordered);
        PASS_BUDGET.set(None);
    }

    /// The queue's side of the card accounting line
    /// (`crate::resource::card_accounting`, which says what the line
    /// holds): the slots that are due, by what their texture has on the
    /// card. Off unless `VICTORY_CARD_ACCOUNTING=1`; then at the first pass
    /// that finds the card without room, and every five seconds after it.
    /// Nothing is made, uploaded or counted as used here. For 18,000 due
    /// slots: 18,000 looks at a title slot and at the texture it views, a
    /// lock each, some milliseconds of the thread that records the frame.
    fn card_accounting(
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        frame: u64,
        room: bool,
    ) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| victory_core::env::var_os("VICTORY_CARD_ACCOUNTING").is_some_and(|v| v == "1")) {
            return;
        }
        // When the next line is due (0: none yet, the card has had room).
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = crate::host::now_ms().max(1);
        let next = NEXT.load(Ordering::Relaxed);
        // (With levels on demand the card may never be without room: the
        // lines then start with the first texture made that way.)
        let by_level = crate::tiles::STATS[4].load(Ordering::Relaxed) > 0;
        let due_now = if next == 0 { !room || by_level } else { now >= next };
        if !due_now || NEXT.compare_exchange(next, now + 5000, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            return;
        }
        // Due slots; of them uploaded before; of them viewing nothing the
        // title fills; and the textures (each once) whose host copy is
        // alive, with their bytes on the card.
        let mut due = [0u64; 5];
        // Textures (each once) that never had a host copy, and ones whose
        // host copy was let go: where their memory is, and its bytes.
        let (mut never, mut gone) = (Vec::new(), Vec::new());
        let mut seen = std::collections::BTreeSet::new();
        for (index, uploaded) in host.texture_slots_all_due(frame) {
            due[0] += 1;
            due[1] += u64::from(uploaded);
            let state = match heap.handle(index).and_then(crate::descriptor::view) {
                Some(View::Placed(false, resource, desc)) if resource[0] != 1 => {
                    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                    match crate::resource::placed_known(address, &resource) {
                        Some(texture) => crate::resource::copy_state(texture),
                        // No title texture was made for it: the pass never
                        // got as far as making one.
                        None => Some((0, crate::resource::placed_bytes(&resource).unwrap_or(0), address)),
                    }
                }
                Some(View::Shader(object, _)) if crate::resource::title_fills(object as This) => {
                    crate::resource::copy_state(object as This)
                }
                _ => None,
            };
            let Some((state, bytes, memory)) = state else {
                due[2] += 1;
                continue;
            };
            if !seen.insert(memory) {
                continue;
            }
            match state {
                2 => {
                    due[3] += 1;
                    due[4] += bytes;
                }
                1 => gone.push((memory, bytes)),
                _ => never.push((memory, bytes)),
            }
        }
        crate::resource::card_accounting(room, due, never, gone);
    }

    /// The texture side of [`State::heap_buffers`]: textures the title fills
    /// itself (streamed pages, layout-library copies) whose views sit in the
    /// view heap are created (placed textures have no host texture until
    /// something reads them) and uploaded, as a table read would do, for
    /// shaders that pick them by a computed index. Within a budget of bytes
    /// per frame and in all; the rest waits for later lists and frames.
    /// The most recently written slots first (`TextureQueue::due`); slots
    /// draws read through tables are not in the queue.
    /// shortcut: uploaded once, and again only when the title rewrites the
    /// slot. A placed texture not all mapped yet is uploaded with what is
    /// there and looked at again (1, 2, 4, ... frames later, at most about
    /// a second): uploaded again when more of it is mapped. Pages mapped
    /// in place of others, and contents changed with no descriptor write,
    /// are missed (hook the page-mapping events for those).
    /// `VICTORY_HEAP_TEXTURES=0` turns it off.
    fn heap_textures(
        &self,
        list: &HostList,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        mut sync: Option<&mut BakeSync>,
    ) -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| victory_core::env::var_os("VICTORY_HEAP_TEXTURES").is_none_or(|v| v != "0")) {
            return true;
        }
        #[cfg(feature = "diagnostics")]
        let pass_began = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        TEX_PASS[8].fetch_add(1, Ordering::Relaxed);
        let memory = crate::host::host().and_then(|h| h.video_memory());
        // `VICTORY_TEXTURE_STAGE_MB` sets it: a backlog of tens of thousands of
        // textures (a scene's first minutes) then drains in fewer frames.
        static PER_FRAME_MB: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        let asked = *PER_FRAME_MB.get_or_init(|| {
            victory_core::env::var("VICTORY_TEXTURE_STAGE_MB")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
        });
        let per_frame = match asked {
            Some(mb) => mb << 20,
            None => {
                let base = staging_budget_per_frame(memory.map(|[budget, ..]| budget));
                if crate::residency::soft_caps() && crate::residency::limited_host_ram() {
                    base.min(128 << 20)
                } else {
                    base
                }
            }
        };
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        static SPENT: AtomicU64 = AtomicU64::new(0);
        let frame = crate::frame::current();
        if FRAME.swap(frame, Ordering::Relaxed) != frame {
            SPENT.store(0, Ordering::Relaxed);
        }
        // No more of them are made while the card has no room
        // (`resource::room`): by what is alive now, not by what was ever
        // staged (4 GB in all, after which later textures stayed empty for
        // the run). The ones nothing names any more are let go, which
        // makes room again: so the slots are still looked at (the pass
        // returned here, and a slot whose texture had been streamed out
        // kept its host copy for as long as the card was full).
        let mut room = crate::resource::room(memory);
        // (Every time for a bake: what it reads stays in what it makes.)
        let bake_pass = crate::texture::BAKING.get()
            || sync.is_some()
            || PASS_BUDGET.get().is_some_and(|(_, _, bake)| bake);
        if !room && (bake_pass || full_let_go_due(crate::host::now_ms())) {
            // Give idle textures and host copies one immediate
            // chance to leave before refusing new texture slots.
            let began = std::time::Instant::now();
            crate::shadow::let_go_idle();
            crate::resource::let_go_idle();
            room = crate::resource::room(crate::host::host().and_then(|h| h.video_memory()));
            FULL_LET_GO[0].fetch_add(1, Ordering::Relaxed);
            FULL_LET_GO[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
            FULL_LET_GO[2].fetch_add(u64::from(room), Ordering::Relaxed);
        } else if !room {
            FULL_LET_GO[3].fetch_add(1, Ordering::Relaxed);
        }
        // Bytes uploaded by this pass since the card was last asked
        // whether it has room: asked again every 32 MiB (a pass may upload
        // 192 MB and more, and one asking a pass let the queue run some
        // 400 MB past its line while the world loaded: run 193).
        let mut since_asked = 0u64;
        if !room {
            HEAP_TEXTURES_FULL.fetch_add(1, Ordering::Relaxed);
            once!("textures picked by index: the card has no room for more; they wait");
        }
        let mut refused = 0;
        // Room again: the slots held back while the card was full are due
        // now (`full_card_pass`).
        if room {
            tex_pre(2, || host.texture_slots_room(frame));
        }
        // Slots whose texture's memory the runtime mapped, unmapped or
        // wrote since the last pass are due again.
        tex_pre(3, || host.texture_slots_remapped(frame));
        // (`VICTORY_TEX_RECHECK=1`) Slots a whole hash found changed are due too.
        crate::texrecheck::tick(host, frame);
        let baking = crate::texture::BAKING.get();
        if baking {
            tex_pre(4, || host.texture_slots_bake_written(frame));
        }
        tex_pre(5, || host.texture_slots_short(frame));
        // The slots of textures whose first level with memory (levels on
        // demand), or whose host copy for one with more levels, changed since
        // the last pass are made again from it; those whose new view's upload
        // has run are made from that.
        tex_pre(6, || host.texture_views_remade());
        tex_pre(7, || host.texture_slots_flip());
        // And with room, the textures whose upload left a held level
        // without the card's memory are uploaded again.
        if room {
            tex_pre(8, || host.texture_slots_waiting(frame));
        }
        let required = PASS_BUDGET.get().is_some_and(|(_, _, bake)| bake);
        let (mut due, census) = tex_pre(9, || host.texture_slots_due(frame, if baking { 1 << 16 } else { 4096 }));
        // (Those that are due later after all that are due.)
        let on_time = due.len();
        if baking {
            let known: std::collections::HashSet<u32> = due.iter().map(|&(index, _)| index).collect();
            static AHEAD: AtomicU64 = AtomicU64::new(u64::MAX);
            let again = AHEAD.swap(frame, Ordering::Relaxed) == frame;
            let (ahead, _) = host.texture_slots_due(frame + BAKE_AHEAD[usize::from(again)], 1 << 16);
            due.extend(ahead.into_iter().filter(|(index, _)| !known.contains(index)));
        }
        HEAP_TEXTURES_WAITING.store(census[0], Ordering::Relaxed);
        for (count, now) in HEAP_TEXTURES_QUEUE.iter().zip(census) {
            count.store(now, Ordering::Relaxed);
        }
        // Where the card's memory is, and what the due slots would need
        // (`VICTORY_CARD_ACCOUNTING=1`; a line when the card first has no
        // room, and every five seconds after it).
        tex_pre(10, || Self::card_accounting(heap, host, frame, room));
        // The frames in about four seconds, between 16 and 256: how long a
        // slot with nothing to upload waits at most for its next look. In
        // frames alone it was 120: four minutes at the opening cutscene's
        // half a frame per second, while the title streams by the clock.
        // (About a second before the runtime told of the memory it maps:
        // the looks are now only for what that does not tell.)
        static PASSED: AtomicU64 = AtomicU64::new(0);
        let now = crate::host::now_ms();
        let took = now.saturating_sub(PASSED.swap(now, Ordering::Relaxed)).max(1);
        let most = (4000 / took).clamp(16, 256);
        // What a table entry of a texture a shader samples says.
        let sampled = UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 8,
            user_data: 0,
            slot: 0,
        };
        // Also within a time per pass: the pass runs on a thread that
        // records the frame, and making and staging 192 MB of textures took
        // 1.6-2.2 s of each of the world's first twenty frames (run 20).
        // The rest waits for the next frames, as it does past the bytes.
        static SPAN_MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let span = std::time::Duration::from_millis(*SPAN_MS.get_or_init(|| {
            victory_core::env::var("VICTORY_TEXTURE_STAGE_MS")
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(250)
        }));
        // A backlog (a scene's first minutes: 22,000 slots due, 2-3 minutes of black
        // surfaces at 192 MB a frame) gets three times the bytes and the time until it
        // drains; `VICTORY_TEXTURE_CATCHUP=0` keeps the plain budget.
        static CATCHUP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let catchup = *CATCHUP.get_or_init(|| victory_core::env::var_os("VICTORY_TEXTURE_CATCHUP").is_none_or(|v| v != "0"));
        let (per_frame, span) = if catchup && on_time >= 1024 { (per_frame * 3, span * 3) } else { (per_frame, span) };
        // A run made early (`State::early_textures`) has a budget of its
        // own: its bytes on top of what the frame has spent so far.
        // (Not `most`: that is the longest wait between looks, used below.)
        let (span, bytes_at_most) = match PASS_BUDGET.get() {
            Some((ms, bytes, _)) => {
                (std::time::Duration::from_millis(ms), SPENT.load(Ordering::Relaxed).saturating_add(bytes))
            }
            None => (span, per_frame),
        };
        // Apply the shared frame ceiling after early-pass and catch-up budgets.
        // A bake samples its inputs immediately and cannot retry that draw.
        let bytes_at_most = if required || asked.is_some() {
            bytes_at_most
        } else {
            // `VICTORY_TEXTURE_RAM_CAPS=1` takes all of
            // the caps; by default only the critical one.
            crate::residency::texture_pass_limit(bytes_at_most)
        };

        let began = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        if crate::drawmeter::on() {
            TEX_PASS[0].fetch_add(pass_began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        if sync.is_none() {
            BAKE_SERVED.store(0, Ordering::Relaxed);
        }
        let mut served = true;
        // (Fox tex-uploads, meter) The loop's own time: all of it, less the parts timed.
        #[cfg(feature = "diagnostics")]
        let parts_before: u64 = (1..7).map(|i| TEX_PASS[i].load(Ordering::Relaxed)).sum();
        #[cfg(feature = "diagnostics")]
        let loop_began = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let _loop_end = LoopEnd(loop_began, parts_before);
        // (Fox tex-uploads, `VICTORY_TEX_PASS_PREFETCH`) The loop's askings, ahead and at once.
        let prefetched = if tex_prefetch() != 0 { tex_timed(0, || tex_prefetch_answers(heap, host, &due)) } else { Vec::new() };
        let mut looked = 0u64;
        for (position, (index, write)) in due.into_iter().enumerate() {
            looked += 1;
            let mut laps = Laps::new();
            let answer = prefetched.get(position);
            if SPENT.load(Ordering::Relaxed) >= bytes_at_most || began.elapsed() > span {
                served = false;
                #[cfg(feature = "diagnostics")]
                TEX_PASS[12].fetch_add(1, Ordering::Relaxed);
                break;
            }
            #[cfg(feature = "diagnostics")]
            TEX_PASS[9].fetch_add(1, Ordering::Relaxed);
            // A placed texture whose memory is not mapped (not streamed in
            // yet, or streamed out again: the heap keeps tens of thousands
            // of such views) gets no host texture; looked at again soon (a
            // title writes a texture's view before its pages are mapped,
            // and the pass runs early in a frame). One of which some is
            // mapped (a texture streaming in: its smaller mips lie at the
            // start of its memory and arrive first) is uploaded with what
            // is there, and again when more is. (It was uploaded again
            // every 120 frames, changed or not; and asked by its first
            // page alone, one whose first page is the one missing counted
            // as not there.)
            // A slot uploaded whole is looked at again a few times
            // (`RECHECK_FRAMES`): the title writes a texture's view, and
            // may fill the texture's memory itself only afterwards, with
            // no descriptor write and nothing from the runtime to tell of
            // it. The host copy then kept what the memory held at the
            // first look for the rest of the run. The look reads 48 KiB;
            // only a changed texture is uploaded again.
            // `VICTORY_HEAP_RECHECK=0`: uploaded once, as before.
            // One found changed by such a look is looked at in the next frame
            // again: the textures left that change unnoticed are ones the
            // title paints all the time through another view of their pages
            // (all their blocks are shown at other addresses too), and each
            // was shown four frames late, over and over.
            let mut again_in = RECHECK_FRAMES[0];
            // (C3) Why an upload recorded below happens (`texture::cause`).
            let mut cause = crate::texture::cause::OTHER;
            if let Some((at, len, print, looks, uploaded)) = host.texture_slot_checked(index) {
                let ahead_print = answer.and_then(|a| a.0).filter(|&(a, l, _)| (a, l) == (at, len)).map(|a| a.2);
                let now = match ahead_print {
                    Some(p) => {
                        TEX_PREFETCH[1].fetch_add(1, Ordering::Relaxed);
                        if tex_prefetch() == 2 {
                            TEX_PREFETCH[2].fetch_add(1, Ordering::Relaxed);
                            if crate::texture::fingerprint(at, len) != p {
                                TEX_PREFETCH[3].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        p
                    }
                    None => tex_timed(1, || crate::texture::fingerprint(at, len)),
                };
                if now == print {
                    HEAP_TEXTURES_RECHECKED[0].fetch_add(1, Ordering::Relaxed);
                    match RECHECK_FRAMES.get(usize::from(looks) + 1) {
                        Some(wait) => {
                            host.texture_slot_recheck(index, write, frame + wait, (at, len), print, looks + 1, uploaded)
                        }
                        None => host.texture_slot_done(index, write, None),
                    }
                    continue;
                }
                if recheck_soon() {
                    again_in = 1;
                }
                cause = crate::texture::cause::CHANGED;
                let n = HEAP_TEXTURES_RECHECKED[1].fetch_add(1, Ordering::Relaxed);
                // Every one counted on the "texture rechecks" line (the warnings stop at 200).
                crate::texrecheck::untold(looks, len);
                if n < 200 || n.is_multiple_of(1000) {
                    // Whether its pages are the title's at other addresses
                    // too: what is written there is told of there alone.
                    let elsewhere = crate::inplace::shown_elsewhere(at as usize & !0xffff, (at + len) as usize);
                    let first = heap.handle(index).and_then(crate::descriptor::view).map_or(0, |view| match view {
                        View::Placed(false, _, desc) => crate::resource::first_mip(&desc),
                        _ => 0,
                    });
                    tracing::warn!(
                        first_level = first,
                        blocks_shown_elsewhere = elsewhere.len(),
                        slot = index,
                        address = format_args!("{at:#x}"),
                        bytes = len,
                        frames_after_upload = frame.saturating_sub(uploaded),
                        looks,
                        changed = n + 1,
                        "a texture picked by index changed after its upload with nothing to tell of it: uploaded again"
                    );
                }
            }
            laps.at(0);
            let mut partly = None;
            let mut there = None;
            if let Some(View::Placed(false, resource, desc)) = heap.handle(index).and_then(crate::descriptor::view) {
                let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                let first = crate::resource::first_mip(&desc);
                let len = crate::resource::placed_bytes_from(&resource, first).unwrap_or(1);
                let ahead_mapped = answer.and_then(|a| a.1).filter(|&(a, l, _)| (a, l) == (address, len)).map(|a| a.2);
                let mapped = match ahead_mapped {
                    Some(m) => {
                        TEX_PREFETCH[1].fetch_add(1, Ordering::Relaxed);
                        if tex_prefetch() == 2 {
                            TEX_PREFETCH[2].fetch_add(1, Ordering::Relaxed);
                            if crate::texture::mapped_bytes(address as *const u8, len as usize) != m {
                                TEX_PREFETCH[3].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        m
                    }
                    None => tex_timed(2, || crate::texture::mapped_bytes(address as *const u8, len as usize)),
                };
                if mapped == 0 {
                    HEAP_TEXTURES_AWAY.fetch_add(1, Ordering::Relaxed);
                    // Streamed out: what the slot showed is let go.
                    host.texture_slot_gone(index);
                    crate::texrecheck::untrack(host, index);
                    host.texture_slot_later(index, write, frame, most);
                    continue;
                }
                host.texture_slot_here(index);
                there = Some(mapped);
                if mapped < len {
                    if mapped <= host.texture_slot_mapped(index) {
                        HEAP_TEXTURES_PARTLY[0].fetch_add(1, Ordering::Relaxed);
                        host.texture_slot_later(index, write, frame, most);
                        continue;
                    }
                    if !crate::texture::committed(address as *const u8, 1) {
                        HEAP_TEXTURES_PARTLY[2].fetch_add(1, Ordering::Relaxed);
                    }
                    partly = Some(mapped);
                }
            }
            // A texture object the host renders to or writes holds the
            // host's own contents: nothing to bring up to date, and this
            // pass is no use of it (its host copy is made when something
            // uses it, and its slots then: `descriptor::make_waiting`).
            laps.at(1);
            if let Some(View::Shader(object, _)) = heap.handle(index).and_then(crate::descriptor::view)
                && crate::resource::buffer_bytes(object as This).is_none()
                && !crate::resource::title_fills(object as This)
            {
                host.texture_slot_done(index, write, None);
                continue;
            }
            laps.at(2);
            // From here on a host texture is made: not without room. The
            // slot stays due.
            // Not so a slot already made from this very view: its host
            // texture exists, and uploading it again takes none of the
            // card's memory. It was refused all the same, so a texture the
            // title filled after its first upload kept its empty host copy
            // from the moment the card reached the line, which is the first
            // world frame in eight launches of nine: the same slots were
            // found changed again at every pass and never uploaded (run
            // 179: 33,000 such findings), and the main character's face
            // had its colour only in the launches that entered the world
            // under the line. `VICTORY_REUPLOAD_WHEN_FULL=0`: refused, as
            // before.
            if !room {
                let has_its_texture = reupload_when_full()
                    && heap.handle(index).is_some_and(|handle| host.texture_slot_made_from(index, handle));
                if !has_its_texture {
                    refused += 1;
                    if full_card_pass() {
                        // Held back for the frames of about four seconds
                        // (`most`), or until the card has room; the pass
                        // goes on, within a count that bounds one pass.
                        host.texture_slot_held(index, write, frame + most);
                        if refused > 1024 {
                            break;
                        }
                    } else if refused > 256 {
                        break;
                    }
                    continue;
                }
                let n = HEAP_TEXTURES_REUPLOADED_FULL.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 || n.is_multiple_of(500) {
                    tracing::info!(
                        so_far = n,
                        slot = index,
                        "a texture already on the card is brought up to date although the card has no room for new ones"
                    );
                }
            }
            // Gate new host texture creation / staging on commit reserve after
            // `mapped == 0` reclamation (`texture_slot_gone`) has run, and
            // before mirroring a slot to an unuploaded texture.
            if !crate::residency::admit_texture_pass(required) {
                served = false;
                break;
            }
            laps.at(3);
            // A slot that shows the texture by an earlier view of it (one
            // from another level) goes on doing so until the upload of what
            // the new one shows has run.
            let sync_bake = sync.is_some();
            let shows_other = !baking
                && !sync_bake
                && crate::resource::held_only()
                && heap.handle(index).is_some_and(|handle| host.texture_slot_shows_other(index, handle));
            // A slot that shows nothing of it yet, or something else, shows it
            // when the upload has run too.
            let late = !shows_other
                && !baking
                && !sync_bake
                && crate::descriptor::host::show_after()
                && heap.handle(index).is_some_and(|handle| !host.texture_slot_made_from(index, handle));
            let (view, bake_key) = if sync_bake {
                match heap.handle(index).and_then(|handle| host.prepare_bake_slot(index, handle)) {
                    Some((view, key)) => (Some(view), Some(key)),
                    None => (None, None),
                }
            } else {
                let view = tex_timed(3, || {
                    heap.handle(index).and_then(|handle| {
                        if shows_other || late { crate::descriptor::view(handle) } else { host.mirror(index, handle, true) }
                    })
                });
                (view, None)
            };
            let at_once = || {
                if (late || bake_key.is_some()) && let Some(handle) = heap.handle(index) {
                    let _ = host.mirror(index, handle, true);
                }
            };
            laps.at(4);
            let placed = s5(0, || view.as_ref().and_then(crate::descriptor::host::placed_texture));
            if crate::residency::upload_refused() {
                served = false;
                break;
            }
            let resource = match placed.as_ref().or(view.as_ref()) {
                Some(&View::Shader(resource, _)) => resource as This,
                _ => {
                    at_once();
                    host.texture_slot_done(index, write, None);
                    continue;
                }
            };
            let texture = s5(1, || crate::resource::host_resource(resource));
            if crate::residency::upload_refused() {
                served = false;
                break;
            }
            let title_fills = s5(2, || texture.is_some_and(crate::texture::title_written));
            if !title_fills {
                at_once();
                // a render target, a depth or unordered access texture: the host's own
                host.texture_slot_done(index, write, None);
                continue;
            }
            // A texture that has a staging buffer now is one draws read
            // through a table: they upload it, and check it at every
            // submission that samples it.
            let tabled = s5(3, || crate::texture::is_staged(resource));
            // The host copy holds these very bytes: nothing to upload.
            let first = match (&placed, &view) {
                (Some(_), Some(View::Placed(_, _, desc))) => crate::resource::first_mip(desc),
                _ => 0,
            };
            let ahead_same = answer.and_then(|a| a.2).filter(|&(r, f, _)| (r, f) == (resource as usize, first)).map(|a| a.2);
            let same = !tabled
                && match ahead_same {
                    Some(same) => {
                        TEX_PREFETCH[5].fetch_add(1, Ordering::Relaxed);
                        if tex_prefetch() == 2 {
                            TEX_PREFETCH[6].fetch_add(1, Ordering::Relaxed);
                            if crate::texture::unchanged(resource, first) != same {
                                TEX_PREFETCH[7].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        same
                    }
                    None => tex_timed(4, || crate::texture::unchanged(resource, first)),
                };
            laps.at(5);
            if same {
                HEAP_TEXTURES_SAME.fetch_add(1, Ordering::Relaxed);
                if let (Some(sync), Some(key), Some(handle)) = (sync.as_deref_mut(), bake_key, heap.handle(index)) {
                    if let Some(copy) = crate::resource::host_copy(resource) {
                        sync.keep.push(copy);
                    }
                    sync.publish.push((index, handle, key));
                } else {
                    if shows_other && let Some(handle) = heap.handle(index) {
                        let _ = host.mirror(index, handle, true);
                    }
                    // Its bytes are in, or on the way there in a list before.
                    if late && texture.is_some_and(crate::pool::fresh) && !crate::texture::ahead::there(resource) {
                        if let Some(handle) = heap.handle(index) {
                            host.texture_slot_show_after(list, index, handle);
                        }
                    } else {
                        at_once();
                    }
                }
                let again = partly.map(|mapped| (frame + 1, mapped));
                let memory = if again.is_none() && heap_recheck() { crate::texture::title_span(resource, first) } else { None };
                match memory {
                    Some((at, len)) => {
                        let print = crate::texture::fingerprint(at, len);
                        host.texture_slot_recheck(index, write, frame + again_in, (at, len), print, 0, frame);
                        crate::texrecheck::track(host, index, at, len, frame, true, crate::texrecheck::Info::of(resource, first));
                    }
                    None => host.texture_slot_done(index, write, again),
                }
                laps.at(6);
                continue;
            }
            // The first upload of a texture no list has used: on a queue of
            // its own, and the slot shows it as soon as that has run.
            let ahead = if late && !tabled && texture.is_some_and(crate::pool::fresh) {
                tex_timed(5, || crate::texture::ahead::take(resource, first, there.filter(|_| partly.is_none()).unwrap_or(u64::MAX)))
            } else {
                None
            };
            #[cfg(feature = "diagnostics")]
            if ahead.is_some() {
                TEX_PASS[11].fetch_add(1, Ordering::Relaxed);
            }
            if let Some(ahead) = &ahead {
                use crate::texture::ahead::Taken;
                let (Taken::New(job) | Taken::Known(job)) = ahead;
                if let Some(handle) = heap.handle(index) {
                    host.texture_slot_show_ahead(job, index, handle);
                }
                if let Taken::New(job) = ahead {
                    crate::texture::ahead::send(job);
                }
            }
            if ahead.is_none() && crate::residency::upload_refused() {
                served = false;
                break;
            }
            let late = late && ahead.is_none();
            let _ = crate::residency::take_staging_deferred();
            if let Some(view) = &view
                && ahead.is_none()
            {
                // (What was found mapped of it a moment ago is not asked
                // again, unless the host copy may need more.)
                crate::texture::PICKING.set(Some(there.filter(|_| partly.is_none()).unwrap_or(u64::MAX)));
                crate::texture::cause::NEXT.set(if partly.is_some() { crate::texture::cause::PARTIAL } else { cause });
                #[cfg(feature = "diagnostics")]
                TEX_PASS[10].fetch_add(1, Ordering::Relaxed);
                tex_timed(6, || readable(list, sampled.kind, view, 0));
                if sync.is_none() && crate::texture::hoist::on() {
                    crate::texture::hoist::uploaded();
                }
                crate::texture::cause::NEXT.set(crate::texture::cause::OTHER);
                crate::texture::PICKING.set(None);
            }
            laps.at(7);
            // A failed or deferred staging allocation leaves this slot due.
            // Publishing it or marking it served would lose the only retry for
            // some materials.
            if ahead.is_none()
                && (crate::residency::take_staging_deferred() || crate::residency::upload_refused())
            {
                served = false;
                break;
            }
            if let (Some(sync), Some(key), Some(handle)) = (sync.as_deref_mut(), bake_key, heap.handle(index)) {
                if let Some(copy) = crate::resource::host_copy(resource) {
                    sync.keep.push(copy);
                }
                sync.publish.push((index, handle, key));
            }
            if shows_other && let Some(handle) = heap.handle(index) {
                host.texture_slot_flip(list, index, handle);
            }
            if late && let Some(handle) = heap.handle(index) {
                host.texture_slot_show_after(list, index, handle);
            }
            #[cfg(feature = "diagnostics")]
            if crate::book::on()
                && let Some(texture) = texture.filter(|t| crate::pool::fresh(t))
            {
                use windows::core::Interface;
                let raw = texture.as_raw() as usize;
                let asked = crate::host::submissions();
                list.defer_host(move || {
                    let (started, finished) = crate::host::submissions();
                    crate::book::note(raw, || {
                        format!(
                            "; upload for slot {index} recorded at submissions {asked:?}, sent as submission {started} (finished {finished}) at {:.3} s",
                            crate::host::now_ms() as f64 / 1e3
                        )
                    });
                });
            }
            // A texture view the host refuses removes the device: name it.
            static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !GONE.load(Ordering::Relaxed)
                && let Some(why) = crate::descriptor::host::device_removed()
            {
                GONE.store(true, Ordering::Relaxed);
                let text: String = format!("{view:?}").chars().take(300).collect();
                tracing::error!(why, slot = index, "the host device went while textures picked by index were made ready; last: {text}");
                crate::host::log_removal_context();
                return false;
            }
            let (bytes, whole) = crate::texture::staged(resource, there.is_none()).unwrap_or((0, true));
            // Not all of it there: looked at again next frame, and from
            // then on as a slot with nothing new (a placed texture: until
            // more of it is mapped; a texture object at an address the
            // title mapped: again in 120 frames, as before).
            let again = match partly {
                Some(mapped) => Some((frame + 1, mapped)),
                None => (!whole).then_some((frame + 120, 0)),
            };
            if again.is_some() {
                HEAP_TEXTURES_PARTLY[1].fetch_add(1, Ordering::Relaxed);
            }
            if tabled {
                // Nothing was staged here, so nothing is counted or spent,
                // and the staging buffer stays: taking it away made the
                // next draw that reads the texture through a table stage,
                // detile and upload all of it once more.
                HEAP_TEXTURES_TABLED.fetch_add(1, Ordering::Relaxed);
                host.texture_slot_done(index, write, again);
                continue;
            }
            // Uploaded: the list holds the staging buffer until it has run;
            // a table read, or the next look at a texture not all mapped
            // yet, makes it anew. (Kept for those until now: every partly
            // streamed texture of the heap held a staging buffer of its full
            // size for good.)
            let memory = if again.is_none() && heap_recheck() {
                crate::texture::staged_memory(resource)
            } else {
                None
            };
            // (C3) `VICTORY_REMAP_MARKS=guard`: writes through another view
            // of its pages are told from now on (`watch::remap_marks`).
            if crate::watch::remap_marks() != 0 {
                if crate::watch::remap_marks() & 2 != 0
                    && let Some((at, len)) = crate::texture::staged_memory(resource)
                {
                    crate::watch::guard_shown_elsewhere(at as usize, len as usize);
                }
                crate::watch::remap_marks_line();
            }
            crate::texture::unstage(resource);
            SPENT.fetch_add(bytes, Ordering::Relaxed);
            since_asked += bytes;
            if room && since_asked >= 32 << 20 {
                since_asked = 0;
                room = crate::resource::room(crate::host::host().and_then(|h| h.video_memory()));
            }
            HEAP_TEXTURE_BYTES.fetch_add(bytes, Ordering::Relaxed);
            HEAP_TEXTURES.fetch_add(1, Ordering::Relaxed);
            match memory {
                // Whole and uploaded: looked at again (see above).
                Some((at, len)) => {
                    let print = crate::texture::fingerprint(at, len);
                    host.texture_slot_recheck(index, write, frame + again_in, (at, len), print, 0, frame);
                    crate::texrecheck::track(host, index, at, len, frame, false, crate::texrecheck::Info::of(resource, first));
                }
                None => host.texture_slot_done(index, write, again),
            }
        }
        TEX_PREFETCH[4].store(looked, Ordering::Relaxed);
        if sync.is_none() && baking && served {
            BAKE_SERVED.store(host.texture_news().0 + 1, Ordering::Relaxed);
        }
        served
    }

    /// For the frame listing, after a dropped dispatch's line: its group
    /// counts and the compute root arguments it was recorded with (root
    /// constants as hex dwords, root views with the title buffer they
    /// point into). A program that does not translate has no bindings to
    /// list; these say which memory it would have read and written (the
    /// ray-tracing structure builder passes its buffers this way).
    #[cfg(feature = "diagnostics")]
    fn list_dropped_roots(&self, groups: [u32; 3]) {
        crate::capture::op(0, || {
            use std::fmt::Write;
            let [x, y, z] = groups;
            let mut text = format!("  its roots ({x}x{y}x{z}):");
            for (slot, root) in self.compute.iter().enumerate() {
                match root {
                    Root::None => {}
                    Root::Table(a) => {
                        let _ = write!(text, " {slot}=table {a:#x}");
                    }
                    Root::Constants(v) => {
                        let _ = write!(text, " {slot}=constants {:x?}", &v[..v.len().min(48)]);
                    }
                    Root::View(a) => {
                        let _ = write!(text, " {slot}=view {a:#x}");
                        match crate::shadow::extent(*a) {
                            Some((start, len)) => {
                                let _ = write!(text, " in buffer {start:#x}+{len:#x}");
                            }
                            None => text.push_str(" in no buffer"),
                        }
                    }
                }
            }
            text
        });
    }

    /// (Fox T, `VICTORY_BVH_WALK`) After a dispatch of `p`: its node-test counts are
    /// taken, if it has them.
    #[cfg(feature = "diagnostics")]
    fn walked(&mut self, list: &HostList, p: &HostPipeline) {
        if crate::host::walk::on()
            && p.stages.first().is_some_and(|s| s.translated().host.root_uavs.contains(&victory_shader::emit::SLOT_WALK))
        {
            crate::host::walk::after(&list.walks, &list.list, crate::pipeline::label(self.pipeline as This));
            // The copies moved our buffer only; the title's bindings stand.
        }
    }

    /// Runs a dispatch on the host.
    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, flags: u32) {
        // It may write the arguments a window holds clamped.
        self.window = None;
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_skipped(self.pipeline as This) {
            crate::pipeline::note_work_drop(self.pipeline as This, "skipped by shader hash");
            DROPPED.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        // The ray-tracing structure builder's stages run all or none.
        if crate::pipeline::is_builder(self.pipeline as This) && !crate::pipeline::builder_runs() {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_work_drop(self.pipeline as This, "ray-tracing structure builder blocked");
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_why("a stage of the ray-tracing structure builder, which is off".to_owned());
                self.list_dropped_roots([x, y, z]);
            }
            return;
        }
        let Some(p) = crate::pipeline::work_pipeline(self.pipeline as This, None) else {
            once!(
                pipeline = format_args!("{:#x}", self.pipeline),
                "a dispatch without a host pipeline dropped"
            );
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                crate::pipeline::note_family(self.pipeline as This, false, false);
                self.list_dropped_roots([x, y, z]);
            }
            return;
        };
        #[cfg(feature = "diagnostics")]
        crate::pipeline::note_family(self.pipeline as This, false, true);
        if !p.compute {
            once!("a dispatch with a graphics pipeline");
            return;
        }
        if !self.bind(list, p, true) || (self.planes_due(list) && !self.bind(list, p, true)) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            if !crate::pipeline::is_builder(self.pipeline as This) {
                crate::cover::dropped(self.pipeline as This, "dispatch: bind failed", None, Some((p, &self.table_roots(true))));
            }
            // A stage of the structure builder that cannot be bound is a
            // dropped stage: the others stop too.
            if crate::pipeline::is_builder(self.pipeline as This) {
                crate::pipeline::builder_rests("one of its dispatches could not be bound");
            }
            return;
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_builder(self.pipeline as This) {
            crate::capture::op(list as *const _ as usize, || format!("builder {}", p.name));
            self.list_dropped_roots([x, y, z]);
        }
        // Counted in threads: whole groups of them, and the program is told
        // how many of the last one run, where it asks (its `bind` set that to
        // all of them).
        let size = (flags & THREAD_DIMENSIONS != 0 && thread_dimensions())
            .then(|| p.stages.first().and_then(|s| s.translated().threads))
            .flatten();
        let threads = [x, y, z];
        let [x, y, z] = size.map_or(threads, |size| dispatch_groups(threads, size));
        if size.is_some() {
            if !crate::pipeline::is_builder(self.pipeline as This) {
                once!(pipeline = p.name, "a dispatch counted in threads that is not the structure builder's");
            }
            if let Some((param, word)) = compute_word(p, victory_shader::emit::USER_DISPATCH_THREADS_X) {
                // SAFETY: an open list; the root signature has the word.
                unsafe { list.list.SetComputeRoot32BitConstant(param, threads[0], word) };
                // (`VICTORY_BIND_FILTER`) Set outside the record.
                if let Some(g) = self.given[1].get_mut(param as usize) {
                    *g = GivenRoot::None;
                }
            }
        }
        // More than D3D12's 65,535 groups in a dimension (the console takes 32-bit counts):
        // counted; with `VICTORY_GROUPS_SPLIT=1` run in parts along X.
        let wide = x.max(y).max(z) > MOST_GROUPS;
        if wide {
            note_wide(&p.name, x.max(y).max(z), false);
        }
        let split = (wide && x > MOST_GROUPS && y <= MOST_GROUPS && z <= MOST_GROUPS)
            .then(|| compute_word(p, victory_shader::emit::USER_GROUP_OFFSET))
            .flatten()
            .filter(|_| victory_shader::emit::groups_split());
        #[cfg(feature = "diagnostics")]
        list.pass_begin(crate::host::passtimes::Kind::Dispatch, || crate::pipeline::label(self.pipeline as This));
        match split {
            Some((param, word)) => {
                let mut done = 0;
                while done < x {
                    let n = (x - done).min(MOST_GROUPS);
                    // SAFETY: an open list with everything set; the root signature has the word.
                    unsafe {
                        list.list.SetComputeRoot32BitConstant(param, done, word);
                        list.list.Dispatch(n, y, z);
                    }
                    WIDE_GROUPS[4].fetch_add(1, Ordering::Relaxed);
                    done += n;
                }
                // SAFETY: as above; back to no groups before.
                unsafe { list.list.SetComputeRoot32BitConstant(param, 0, word) };
                if let Some(g) = self.given[1].get_mut(param as usize) {
                    *g = GivenRoot::None;
                }
            }
            // SAFETY: an open list with everything set.
            None => unsafe { list.list.Dispatch(x, y, z) },
        }
        #[cfg(feature = "diagnostics")]
        if crate::drawmeter::on() && !crate::pipeline::is_builder(self.pipeline as This) {
            crate::cover::dispatch(self.pipeline as This, p, &self.table_roots(true), [x, y, z], p.stages.first().and_then(|s| s.translated().threads));
        }
        #[cfg(feature = "diagnostics")]
        list.pass_end();
        #[cfg(feature = "diagnostics")]
        self.walked(list, p);
        self.buffers_written();
        DISPATCHED.fetch_add(1, Ordering::Relaxed);
        if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
            && crate::ambient::on()
            && self.ambient(list, p, role)
        {
            self.host_pipeline = 0;
            self.host_roots[1] = 0;
        }
    }

    /// The stand-in for the indirect light after a dispatch of `p`
    /// (`crate::ambient`). Whether it recorded anything.
    fn ambient(&self, list: &HostList, p: &HostPipeline, role: crate::ambient::Role) -> bool {
        use crate::ambient::{
            AIR, DEPTH, DEPTH_PLANE, LIGHT, MATERIAL, RADIANCE, REFLECT, REFLECT_DEPTH, REFLECTED, Role,
            SKY_PROBE, Views,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UINT;
        if !crate::ambient::enabled(role) {
            return false;
        }
        let Some(t) = p.stages.first().map(|s| s.translated()) else {
            return false;
        };
        // The title resource the program reads or writes through a table at (root parameter,
        // dwords into the table).
        let resource = |kind: ResourceType, (slot, offset): (u8, u32)| {
            t.used.iter().find(|u| {
                u.kind == kind && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
            })?;
            let Some(Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
                return None;
            };
            match crate::descriptor::view(table + u64::from(offset) * 4)? {
                View::Shader(r, _) | View::Unordered(r, ..) => Some(r),
                _ => None,
            }
        };
        // (KLBF_EYES_FIX) The water mirrors the sky truly: its images are left alone.
        if role == Role::WaterResolve {
            if let Some(r) = resource(ResourceType::Srv, REFLECT) {
                crate::ambient::note_water(r);
            }
            return false;
        }
        if role == Role::Reflect && resource(ResourceType::Uav, REFLECT).is_some_and(crate::ambient::is_water) {
            return false;
        }
        let Some(heap) = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This).host()).flatten()
        else {
            return false;
        };
        let entry = |kind: ResourceType, (slot, offset): (u8, u32)| {
            let resource = resource(kind, (slot, offset))?;
            let start = match self.ambient_tables.iter().find(|m| m.0 == slot) {
                Some(m) => m.1,
                None => self.user_value(true, slot, RootType::Table, 0),
            };
            let host = crate::resource::host_resource(resource as This)?;
            // SAFETY: a live resource.
            let desc = unsafe { host.GetDesc() };
            Some((desc, heap.gpu_handle((start + offset * 4) / 32)))
        };
        let image = match role {
            Role::Resolve => entry(ResourceType::Uav, LIGHT),
            Role::Radiance => entry(ResourceType::Uav, RADIANCE),
            Role::Air => entry(ResourceType::Uav, AIR),
            Role::Reflect => entry(ResourceType::Uav, REFLECT),
            Role::Reflections => REFLECTED.iter().find_map(|&at| {
                entry(ResourceType::Uav, at).filter(|(desc, _)| desc.Format.0 == 42)
            }),
            Role::WaterResolve => return false,
        };
        let depth = match role {
            Role::Resolve if crate::ambient::reflect_level() > 0.0 || crate::ambient::local() => {
                entry(ResourceType::Srv, DEPTH_PLANE)
            }
            Role::Resolve => entry(ResourceType::Srv, DEPTH),
            Role::Reflections => entry(ResourceType::Srv, REFLECT_DEPTH),
            _ => image,
        };
        let (Some((of, image)), Some((seen, depth))) = (image, depth) else {
            once!(?role, "no stand-in for the indirect light: other tables");
            return false;
        };
        // (R32_UINT holding R9G9B9E5; R11G11B10_FLOAT.)
        let format = if matches!(role, Role::Resolve | Role::Reflections) {
            42
        } else {
            26
        };
        let volume = of.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        if of.Format.0 != format || (seen.Width, seen.Height) != (of.Width, of.Height) || volume != (role == Role::Air) {
            once!(?role, format = of.Format.0, "no stand-in for the indirect light: another image");
            return false;
        }
        let material = if role == Role::Resolve && crate::ambient::darks() > 0.0 {
            let (slot, offset) = MATERIAL;
            let shader_view = match self.roots_ref(true).get(usize::from(slot)) {
                Some(Root::Table(table)) => {
                    match crate::descriptor::view(table + u64::from(offset) * 4) {
                        Some(View::Shader(_, None)) => true,
                        Some(View::Shader(_, Some(desc))) => {
                            desc[0] == DXGI_FORMAT_R8_UINT.0 as u32
                                && desc[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            let material = shader_view
                .then(|| entry(ResourceType::Srv, MATERIAL))
                .flatten()
                .and_then(|(desc, handle)| {
                    // The title packs material occlusion in a full-size R8_UINT texture.
                    (desc.Format == DXGI_FORMAT_R8_UINT
                        && desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                        && desc.DepthOrArraySize == 1
                        && (desc.Width, desc.Height) == (of.Width, of.Height))
                        .then_some(handle)
                });
            if material.is_none() {
                once!("no ambient darkening: the resolve has no matching material occlusion view");
            }
            material
        } else {
            None
        };
        let probe = if role == Role::Reflections && crate::ambient::skylit() {
            let (slot, offset) = SKY_PROBE;
            let cube_view = matches!(
                self.roots_ref(true).get(usize::from(slot)),
                Some(Root::Table(table))
                    if matches!(
                        crate::descriptor::view(table + u64::from(offset) * 4),
                        Some(View::Shader(_, Some(view)))
                            if view[1] == D3D12_SRV_DIMENSION_TEXTURECUBE.0 as u32
                    )
            );
            let cube = cube_view
                .then(|| entry(ResourceType::Srv, SKY_PROBE))
                .flatten()
                .filter(|(desc, _)| {
                    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                        && desc.Format.0 == 67
                        && desc.DepthOrArraySize == 6
                })
                .map(|(_, handle)| handle);
            if cube.is_none() {
                once!("no sky probe for the reflections' sky-lit test: another table");
            }
            cube
        } else {
            None
        };
        #[cfg(feature = "diagnostics")]
        let timing = match role {
            Role::Reflect => Some("reflection hold (VICTORY_REFLECT_FIX)"),
            Role::Reflections => Some("reflection stand-in (VICTORY_REFLECT_STANDIN)"),
            _ => None,
        };
        #[cfg(feature = "diagnostics")]
        if let Some(name) = timing {
            list.pass_begin(crate::host::passtimes::Kind::Layer, || {
                std::sync::Arc::from(name)
            });
        }
        let done = crate::ambient::after(
            list,
            role,
            &Views {
                image,
                depth,
                material,
                size: [of.Width as u32, of.Height],
                slices: u32::from(of.DepthOrArraySize),
                probe,
            },
        );
        #[cfg(feature = "diagnostics")]
        if timing.is_some() {
            list.pass_end();
        }
        done
    }

    /// What a draw or dispatch runs, for the device-removed report
    /// (diagnostics): the pipeline, then per stage the user data it gets
    /// (with the view at that heap index, if one is), the host addresses
    /// of its root views and the views its tables name.
    #[cfg(feature = "diagnostics")]
    fn op_text(&self, kind: String, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return kind;
        };
        let mut text = format!("{kind} {}", p.name);
        // What it draws into (a dispatch writes through its views below).
        if !compute {
            let described = |t: usize| {
                crate::resource::host_made(t as This).map(|r| {
                    // SAFETY: a live resource.
                    let d = unsafe { r.GetDesc() };
                    format!("{t:#x} {}x{} f{}", d.Width, d.Height, d.Format.0)
                })
            };
            let targets: Vec<String> = self.targets.iter().filter_map(|&t| described(t)).collect();
            let _ = write!(text, " targets {targets:?} depth {:?} state [{}]", described(self.depth), p.state);
            // The title's scissor and viewport at this draw (the first of
            // each): the title draws what it sees through a
            // portal (a window, from inside a room) under the portal's
            // rectangle, and the listing did not say which draws those are.
            if let Some(r) = self.scissors.first() {
                let _ = write!(text, " scissor [{} {} {} {}]", r.left, r.top, r.right, r.bottom);
            }
            if let Some(v) = self.viewports.first() {
                let _ = write!(
                    text,
                    " viewport [{} {} {} {} depth {}..{}]",
                    v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
                );
            }
        }
        let views = (self.heaps[0] != 0)
            .then(|| crate::descriptor::heap(self.heaps[0] as This).host())
            .flatten();
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}:", stage.shader.hash);
            for u in &t.host.user_data {
                let v = match u.root {
                    RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                    _ => self.user_value(compute, u.slot, u.root, u.dword),
                };
                let _ = write!(text, " u{}={v:#x}", u.index);
                let index = if u.root == RootType::Table { v / 32 } else { v };
                if let Some(slot) = views.and_then(|h| h.describe_slot(index)) {
                    let _ = write!(text, " [heap {index}: {slot}]");
                }
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address)) = self.roots_ref(compute).get(usize::from(slot)) {
                    let host = crate::shadow::find(*address, 1)
                        .map(|s| (s.gpu(*address), s.left(*address)));
                    let _ = write!(text, " root{slot}={address:#x} host {host:#x?}");
                }
            }
        }
        let _ = write!(text, " tables {:?}", self.reads(compute));
        if !compute && !list_slots().is_empty() {
            text.push_str(&self.slots_text());
        }
        text
    }

    /// For the frame listing, after a draw whose shader `VICTORY_LIST_SLOTS`
    /// names: the heap slots it will pick textures from by index, and what
    /// the title and the host hold there (one `~slot` line each), with the
    /// words they were read from (`~raw` lines, to decode offline what is
    /// not decoded here).
    ///
    /// Where the slots are, for the title's character shaders
    /// (`PS_DeferredPedTexturedNC`, from their native code): in the small
    /// buffers and constants of the draw's own table (every word of those
    /// that names a texture view gets a line); in the material record, at
    /// the byte offset the draw's constants (table 1, dword 56) hold at
    /// 0x1c, of the buffer at table 0, dword 160; and in the record at the
    /// byte offset the second root constant holds of the buffer at table 0,
    /// dword 688. A word that is a small number by chance and names a
    /// texture gets a line too.
    #[cfg(feature = "diagnostics")]
    fn slots_text(&self) -> String {
        use std::fmt::Write;
        const MATERIALS: u32 = 160;
        const GLOBAL: u32 = 688;
        const DRAW_CONSTANTS: u32 = 56;
        let wanted = list_slots();
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return String::new();
        };
        let Some(stage) = p.stages.iter().find(|s| wanted.iter().any(|w| s.shader.hash.starts_with(w.as_str())))
        else {
            return String::new();
        };
        let Some(heap) = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())
        else {
            return String::new();
        };
        let t = stage.translated();
        let mut text = String::new();
        let entry = |slot: u8, dwords: u32| -> Option<View> {
            let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(slot)) else {
                return None;
            };
            crate::descriptor::view(table + u64::from(dwords) * 4)
        };
        let mut material = None;
        for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
            let label = format!("s{}+{}", u.slot, u.table_offset_dwords);
            let Some(view) = entry(u.slot, u.table_offset_dwords) else {
                let _ = write!(text, "\n    ~table {label} no view");
                continue;
            };
            let range = match &view {
                View::Constant(address, size) => Some((*address, u64::from(*size))),
                other => crate::descriptor::host::buffer_range(other),
            };
            match range {
                // A small buffer or constants: its words.
                Some((address, len)) if len <= 2048 => {
                    Self::slot_words(&mut text, heap, &label, address, len as usize);
                    if u.slot == 1 && u.table_offset_dwords == DRAW_CONSTANTS && len >= 0x20 {
                        let mut word = [0u8; 4];
                        if crate::host::read_into((address + 0x1c) as *const u8, &mut word) {
                            material = Some(u32::from_le_bytes(word));
                        }
                    }
                }
                Some(_) => {}
                // A texture read through the table: the title slot it sits in.
                None => {
                    let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(u.slot)) else {
                        continue;
                    };
                    match heap.index(table + u64::from(u.table_offset_dwords) * 4) {
                        Some(index) => text.push_str(&Self::slot_line(heap, &format!("table:{label}"), 0, index)),
                        None => {
                            let _ = write!(text, "\n    ~table {label} title=[{}]", view_state(Some(&view)));
                        }
                    }
                }
            }
        }
        let uses = |slot: u8, dwords: u32| {
            t.used.iter().any(|u| u.root == RootType::Table && u.slot == slot && u.table_offset_dwords == dwords)
        };
        if let Some(at) = material
            && uses(0, MATERIALS)
            && let Some((base, len)) = entry(0, MATERIALS).as_ref().and_then(crate::descriptor::host::buffer_range)
        {
            let at = u64::from(at);
            let _ = write!(text, "\n    ~material record at {at:#x} of the buffer at {base:#x} bytes {len}");
            if at + 64 <= len {
                Self::slot_words(&mut text, heap, "M", base + at, 64);
            }
            if at + 1936 + 512 <= len {
                Self::slot_words(&mut text, heap, "M+1936", base + at + 1936, 512);
            }
        }
        if uses(0, GLOBAL)
            && let Some(slot) = t.used.iter().find(|u| u.root == RootType::Constants).map(|u| u.slot)
            && let Some(Root::Constants(words)) = self.roots_ref(false).get(usize::from(slot))
            && let Some(&at) = words.get(1)
            && let Some((base, len)) = entry(0, GLOBAL).as_ref().and_then(crate::descriptor::host::buffer_range)
        {
            let at = u64::from(at);
            let _ = write!(text, "\n    ~root constants {words:08x?}: record at {at:#x} of the buffer at {base:#x} bytes {len}");
            if at + 64 <= len {
                Self::slot_words(&mut text, heap, "G", base + at, 64);
            }
        }
        text
    }

    /// Up to 512 bytes of title memory at `address` as hex words (a `~raw`
    /// line), and a `~slot` line for every word of them that names a
    /// texture view in `heap`.
    #[cfg(feature = "diagnostics")]
    fn slot_words(text: &mut String, heap: &crate::descriptor::Heap, label: &str, address: u64, len: usize) {
        use std::fmt::Write;
        let mut bytes = vec![0u8; len.min(512) & !3];
        if bytes.is_empty() || !crate::host::read_into(address as *const u8, &mut bytes) {
            let _ = write!(text, "\n    ~raw {label} at {address:#x} bytes {len}: unreadable");
            return;
        }
        let words: Vec<u32> =
            bytes.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let _ = write!(text, "\n    ~raw {label} at {address:#x} bytes {len}:");
        for w in &words {
            let _ = write!(text, " {w:08x}");
        }
        for (i, &index) in words.iter().enumerate() {
            let names = index != 0
                && heap
                    .handle(index)
                    .and_then(crate::descriptor::view)
                    .as_ref()
                    .is_some_and(crate::descriptor::host::is_texture_view);
            if names {
                text.push_str(&Self::slot_line(heap, label, i * 4, index));
            }
        }
    }

    /// One `~slot` line: where the slot number was read (`from`, byte
    /// `at`), what the title's heap holds in slot `index` with the state
    /// of that texture ([`view_state`]), what the host slot was made from,
    /// and what the queue of textures picked by index knows of it.
    #[cfg(feature = "diagnostics")]
    fn slot_line(heap: &crate::descriptor::Heap, from: &str, at: usize, index: u32) -> String {
        let title = heap.handle(index).and_then(crate::descriptor::view);
        let host: String = heap
            .host()
            .and_then(|h| h.describe_slot(index))
            .unwrap_or_else(|| "none".into())
            .chars()
            .take(90)
            .collect();
        let queue = match heap.host() {
            Some(h) => h.texture_slot_state(index, crate::frame::current()),
            None => "no host heap".into(),
        };
        format!(
            "\n    ~slot from={from}+{at:#x} slot={index} title=[{}] host=[{host}] queue=[{queue}]",
            view_state(title.as_ref())
        )
    }

    /// A mesh draw under `VICTORY_MESH_TEST=scissor` rasterises one pixel:
    /// the scissors before it (`on`), the title's after it.
    fn mesh_scissor(&self, list: &HostList, on: bool) {
        if mesh_test() != 2 {
            return;
        }
        if on {
            let one = RECT { left: 0, top: 0, right: 1, bottom: 1 };
            crate::draw::scissors(list, &vec![one; self.scissors.len().max(1)]);
        } else if !self.scissors.is_empty() {
            crate::draw::scissors(list, &self.scissors);
        }
    }

    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        self.window = None;
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let ran = mesh_test() != 1
            && mesh_kept(self.pipeline)
            && self.prepare_for(list, false, true)
            && match list.list.cast::<ID3D12GraphicsCommandList6>() {
                Ok(l6) => {
                    #[cfg(feature = "diagnostics")]
                    list.note_op(|| self.op_text(format!("mesh {x}"), false));
                    self.mesh_scissor(list, true);
                    #[cfg(feature = "diagnostics")]
                    if let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) {
                        list.ran_indirect(p.pso.as_raw() as usize, &p.name, crate::host::indirects::DIRECT, x, &self.user);
                    }
                    // (The host takes 65,535 groups in a dimension: more is
                    // undefined there.)
                    if x > 65_535 {
                        once!(x, "a mesh dispatch of more groups than the host takes: cut");
                    }
                    #[cfg(feature = "diagnostics")]
                    list.pass_begin(crate::host::passtimes::Kind::Mesh, || crate::pipeline::label(self.pipeline as This));
                    // SAFETY: an open list with everything set.
                    unsafe { l6.DispatchMesh(x.min(65_535), 1, 1) };
                    #[cfg(feature = "diagnostics")]
                    list.pass_end();
                    self.drew(crate::pipeline::host_pipeline(self.pipeline as This));
                    self.mesh_scissor(list, false);
                    DRAWN.fetch_add(1, Ordering::Relaxed);
                    true
                }
                Err(_) => false,
            };
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// The walls trace (`crate::host::walls_trace`): one log line per
    /// frame with the draws of its main pass (four or more colour targets)
    /// by scissor rectangle, and how often each of the title's culling
    /// programs was dispatched. The title clips what it draws
    /// through a window or door to that opening's rectangle while it holds
    /// the camera to be in a room (run 182, frame 1529: 1,386 draws under
    /// `531 0 1789 1337`); in a launch without the room's walls the same
    /// shot has no such rectangle (run 187, frame 1414). The line shows
    /// the frame in which that changes.
    fn walls_census(&self, p: &HostPipeline, compute: bool) {
        const CULL: [(&str, &str); 9] = [
            ("55679a0547649d0b", "tree"),
            ("89d08e561897d4e5", "tree_imposter"),
            ("9209777e8face9dd", "grass"),
            ("17af15c4015cb4b6", "prop"),
            ("fdd56d97a806bcca", "prop_nocull"),
            ("42f717f1b4d18e94", "simple"),
            ("1c4b3c0547e3e6fa", "slod"),
            ("9146291b38ea9ce1", "meshlet_args"),
            ("42683eebec081520", "depth_pyramid_cpu_occlusion"),
        ];
        type Census = (u64, std::collections::BTreeMap<[i32; 4], u32>, [u32; 9]);
        static CENSUS: std::sync::Mutex<Census> =
            std::sync::Mutex::new((u64::MAX, std::collections::BTreeMap::new(), [0; 9]));
        let frame = crate::frame::current();
        let mut census = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
        if census.0 != frame {
            let draws: u32 = census.1.values().sum();
            if draws > 0 {
                let mut rects: Vec<([i32; 4], u32)> = census.1.iter().map(|(r, n)| (*r, *n)).collect();
                rects.sort_unstable_by(|a, b| b.1.cmp(&a.1));
                let scissors: Vec<String> = rects
                    .iter()
                    .take(5)
                    .map(|(r, n)| format!("{} {} {} {} x{n}", r[0], r[1], r[2], r[3]))
                    .collect();
                let counts = census.2;
                let culling: Vec<String> = CULL
                    .iter()
                    .zip(counts)
                    .filter(|(_, n)| *n > 0)
                    .map(|(c, n)| format!("{}={n}", c.1))
                    .collect();
                tracing::info!(
                    frame = census.0,
                    main_pass_draws = draws,
                    rectangles = rects.len(),
                    scissors = ?scissors,
                    culling = ?culling,
                    "walls trace: the frame's main pass by scissor rectangle, and its culling dispatches"
                );
            }
            census.0 = frame;
            census.1.clear();
            census.2 = [0; 9];
        }
        if compute {
            for (i, c) in CULL.iter().enumerate() {
                if p.stages.iter().any(|s| s.shader.hash.as_str() == c.0) {
                    census.2[i] += 1;
                }
            }
        } else if self.targets.iter().filter(|&&t| t != 0).count() >= 4 {
            let r = self.scissors.first().map_or([0; 4], |r| [r.left, r.top, r.right, r.bottom]);
            *census.1.entry(r).or_insert(0) += 1;
        }
    }

    fn roots_ref(&self, compute: bool) -> &Vec<Root> {
        if compute {
            &self.compute
        } else {
            &self.graphics
        }
    }

    /// (Fox T, `VICTORY_TABLE_MEMO`) Before a table entry at `handle` read
    /// as `kind` is made readable: skip it if this list made the same entry
    /// (the same descriptor bytes, read the same way) readable and nothing
    /// changed in the list since; what it does then (its views, refreshes,
    /// texture states, twins) is all done, and every change bumps the epoch.
    fn entry_begin(
        &mut self,
        list: &HostList,
        handle: u64,
        kind: ResourceType,
        direct: bool,
    ) -> EntryMemo {
        let mode = table_memo();
        let fast = tables_fast();
        if mode == 0 && (!fast || kind != ResourceType::Srv) {
            return EntryMemo::Off;
        }
        // SAFETY: a descriptor slot in title memory, as `tables` reads it.
        let bytes = unsafe { (handle as *const [u64; 4]).read_unaligned() };
        let tested = TESTED_DEPTH.get();
        let key = (handle, bytes, kind, STORES.get(), tested.0, fast && direct);
        let epoch = list.epoch();
        memo_count(0);
        #[cfg(feature = "diagnostics")]
        crate::drawmeter::hashed(crate::drawmeter::H::EntryMemo, 50, || {
            crate::drawmeter::hash_with::<std::hash::BuildHasherDefault<crate::host::AddressHash>, _>(&key)
        });
        let found = if fast {
            if self.entry_generation == 0 {
                self.entry_generation = next_entry_generation();
            }
            SAME_ENTRIES.with_borrow(|cache| {
                cache
                    .get(entry_cache_index(&key))
                    .copied()
                    .flatten()
                    .filter(|(generation, known, _)| {
                        *generation == self.entry_generation && *known == key
                    })
                    .map(|(_, _, value)| value)
            })
        } else {
            self.entry_memo.get(&key).copied()
        };
        let (hit, depth_hit) = match found {
            None => {
                memo_count(9);
                (false, false)
            }
            Some((e, _, _)) if e != epoch => {
                memo_count(10);
                (false, false)
            }
            Some((_, depth, seen)) if copy_stands(seen, handle) => (true, depth),
            Some(_) => {
                memo_count(11);
                (false, false)
            }
        };
        if hit {
            memo_count(1);
            if mode != 2 {
                if depth_hit {
                    TESTED_DEPTH.set((tested.0, true));
                }
                return EntryMemo::Skip;
            }
        }
        if fast {
            let _ = crate::residency::take_staging_deferred();
        }
        TESTED_DEPTH.set((tested.0, false));
        let steps = if !fast || mode == 2 {
            list.deferred_steps()
        } else {
            0
        };
        EntryMemo::Do {
            key,
            hit,
            epoch,
            steps,
            depth_before: tested,
            depth_hit,
        }
    }

    /// (Fox T, `VICTORY_TABLE_MEMO`) After the entry of [`State::entry_begin`].
    fn entry_end(&mut self, list: &HostList, memo: EntryMemo, view: Option<&crate::descriptor::View>) {
        let EntryMemo::Do { key, hit, epoch, steps, depth_before, depth_hit } = memo else {
            return;
        };
        let depth = TESTED_DEPTH.get().1;
        TESTED_DEPTH.set((depth_before.0, depth_before.1 || depth));
        if hit {
            if list.epoch() != epoch {
                memo_count(2);
                static SAID: AtomicU64 = AtomicU64::new(0);
                if SAID.fetch_add(1, Ordering::Relaxed) < 20 {
                    tracing::warn!(
                        handle = format_args!("{:#x}", key.0),
                        kind = ?key.2,
                        stores = key.3,
                        tested = format_args!("{:#x}", key.4),
                        ?view,
                        "table memo (verify): a remembered entry's whole path changed the list"
                    );
                }
            }
            if list.deferred_steps() != steps {
                memo_count(3);
            }
            if depth != depth_hit {
                memo_count(4);
            }
        }
        let fast = tables_fast();
        if !fast && self.entry_memo.len() >= 1 << 16 {
            self.entry_memo.clear();
        }
        #[cfg(feature = "diagnostics")]
        crate::drawmeter::hashed(crate::drawmeter::H::EntryMemo, 50, || {
            crate::drawmeter::hash_with::<std::hash::BuildHasherDefault<crate::host::AddressHash>, _>(&key)
        });
        let view = if fast && crate::residency::staging_deferred() {
            None
        } else {
            view
        };
        let value = view
            .and_then(memo_copy)
            .map(|seen| (list.epoch(), depth, seen));
        if fast {
            SAME_ENTRIES.with_borrow_mut(|cache| {
                if cache.is_empty() {
                    cache.resize(ENTRY_CACHE_SIZE, None);
                }
                cache[entry_cache_index(&key)] =
                    value.map(|value| (self.entry_generation, key, value));
            });
            if value.is_none() {
                memo_count(12);
            }
        } else if let Some(value) = value {
            self.entry_memo.insert(key, value);
        } else {
            memo_count(12);
            self.entry_memo.remove(&key);
        }
    }

    /// (Fox draw-cost, `VICTORY_READY_BY_VIEW`) Before `view` read as `kind`
    /// is made readable: skip it if this list made the same view readable the
    /// same way and nothing changed in the list since.
    fn view_begin(&mut self, list: &HostList, view: &crate::descriptor::View, kind: ResourceType) -> ViewMemo {
        use crate::drawmeter::{C, count};
        let mode = ready_by_view();
        if mode == 0 {
            return ViewMemo::Off;
        }
        let tested = TESTED_DEPTH.get();
        let key = (view.clone(), kind, STORES.get(), tested.0);
        let epoch = list.epoch();
        count(C::RvLooked, 1);
        let (hit, depth_hit) = match self.ready_memo.get(&key) {
            Some(&(e, depth, seen)) if e == epoch && view_copy_stands(seen, view) => (true, depth),
            _ => (false, false),
        };
        if hit {
            count(C::RvHits, 1);
            if mode == 1 {
                if depth_hit {
                    TESTED_DEPTH.set((tested.0, true));
                }
                return ViewMemo::Skip;
            }
        }
        TESTED_DEPTH.set((tested.0, false));
        ViewMemo::Do { key, hit, epoch, steps: list.deferred_steps(), depth_before: tested, depth_hit }
    }

    /// (Fox draw-cost, `VICTORY_READY_BY_VIEW`) After the view of [`State::view_begin`].
    fn view_end(&mut self, list: &HostList, memo: ViewMemo, view: &crate::descriptor::View) {
        use crate::drawmeter::{C, count};
        let ViewMemo::Do { key, hit, epoch, steps, depth_before, depth_hit } = memo else {
            return;
        };
        let depth = TESTED_DEPTH.get().1;
        TESTED_DEPTH.set((depth_before.0, depth_before.1 || depth));
        if hit {
            // Verify: the whole path changed nothing.
            if list.epoch() != epoch {
                count(C::RvEpoch, 1);
            }
            if list.deferred_steps() != steps {
                count(C::RvSteps, 1);
            }
            if depth != depth_hit {
                count(C::RvDepth, 1);
            }
        }
        if self.ready_memo.len() >= 1 << 16 {
            self.ready_memo.clear();
        }
        match memo_copy(view) {
            Some(seen) => {
                self.ready_memo.insert(key, (list.epoch(), depth, seen));
            }
            None => {
                self.ready_memo.remove(&key);
            }
        }
    }

    /// `readable(list, kind, view, record)`, once per list for the same view
    /// read the same way while nothing changes (`VICTORY_READY_BY_VIEW`).
    fn readable_once(&mut self, list: &HostList, kind: ResourceType, view: &crate::descriptor::View, record: u64) {
        let memo = self.view_begin(list, view, kind);
        if matches!(memo, ViewMemo::Skip) {
            return;
        }
        readable(list, kind, view, record);
        self.view_end(list, memo, view);
    }

    /// (Fox T, `VICTORY_TABLE_MEMO`) [`root_view`], once per list for the
    /// same address and kind while nothing changes in the list.
    fn root_view_memo(&mut self, list: &HostList, address: u64, srv: bool) -> Option<u64> {
        if table_memo() == 0 {
            return root_view(list, address, srv);
        }
        let key = (address, u8::from(srv));
        let epoch = list.epoch();
        memo_count(5);
        #[cfg(feature = "diagnostics")]
        crate::drawmeter::hashed(crate::drawmeter::H::ViewMemo, 9, || {
            crate::drawmeter::hash_with::<std::hash::BuildHasherDefault<crate::host::AddressHash>, _>(&key)
        });
        let known = self.view_memo.get(&key).copied().filter(|&(e, _)| e == epoch);
        if let Some((_, gpu)) = known {
            memo_count(6);
            if table_memo() == 1 {
                return gpu;
            }
        }
        let steps = list.deferred_steps();
        let gpu = root_view(list, address, srv);
        if let Some((_, was)) = known {
            if list.epoch() != epoch || list.deferred_steps() != steps {
                memo_count(7);
            }
            if was != gpu {
                memo_count(8);
            }
        }
        if self.view_memo.len() >= 1 << 14 {
            self.view_memo.clear();
        }
        self.view_memo.insert(key, (list.epoch(), gpu));
        gpu
    }

    /// (Fox T, `VICTORY_TABLE_MEMO`) A root view's bringing up to date
    /// (`key`: address and kind) done earlier in the list with nothing changed
    /// since: true if it was, and `whole` need not run (verify: `whole` runs
    /// here, and what it changed is counted). False: the caller runs it.
    fn root_ready_memo(&mut self, list: &HostList, key: (u64, u8), whole: impl FnOnce(&HostList)) -> bool {
        if table_memo() == 0 {
            return false;
        }
        let epoch = list.epoch();
        memo_count(5);
        let known = self.view_memo.get(&key).is_some_and(|&(e, _)| e == epoch);
        if !known {
            // The caller does it: a refresh and a declared write are steps
            // of their own, no change of the epoch.
            if self.view_memo.len() >= 1 << 14 {
                self.view_memo.clear();
            }
            self.view_memo.insert(key, (epoch, None));
            return false;
        }
        memo_count(6);
        if table_memo() == 2 {
            let steps = list.deferred_steps();
            whole(list);
            if list.epoch() != epoch || list.deferred_steps() != steps {
                memo_count(7);
            }
        }
        true
    }

    fn table_entry(&mut self, list: &HostList, u: &UsedResource, compute: bool) {
        let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return;
        };
        let handle = table + u64::from(u.table_offset_dwords) * 4;
        let fast = tables_fast();
        let heap = if fast {
            let Some(heap) = self.heap_of(handle) else {
                return;
            };
            Some(heap)
        } else {
            None
        };
        // The fast memo reads a full view record. Check the bound range before
        // enabling that read on direct entries (snapshot tables already do so).
        let memo = if !fast
            || heap.is_some_and(|heap| !heap.samplers() && (handle - heap.start).is_multiple_of(32))
        {
            self.entry_begin(list, handle, u.kind, true)
        } else {
            EntryMemo::Off
        };
        if matches!(memo, EntryMemo::Skip) {
            return;
        }
        let view = heap
            .or_else(|| self.heap_of(handle))
            .and_then(|heap| self.table_entry_whole(list, u, handle, heap));
        self.entry_end(list, memo, view.as_ref());
    }

    fn table_entry_whole(
        &mut self,
        list: &HostList,
        u: &UsedResource,
        handle: u64,
        heap: &'static crate::descriptor::Heap,
    ) -> Option<crate::descriptor::View> {
        let (Some(host), Some(index)) = (heap.host(), heap.index(handle)) else {
            return None;
        };
        let view = host.mirror(index, handle, true)?;
        self.readable_once(list, u.kind, &view, handle);
        // Up to date by this draw: not the texture pass's to make.
        if crate::descriptor::host::is_texture_view(&view) {
            host.texture_slot_tabled(index, true);
        } else {
            host.slot_tabled(index);
        }
        Some(view)
    }

    /// The descriptors a shader reads through tables. Tables holding a
    /// constant buffer are made afresh for the draw in dynamic slots, with
    /// the constant data copied to upload memory when the list is
    /// submitted: the host wants constant buffers 256-byte aligned, the
    /// console only 16. Returns those tables' new byte offsets by root
    /// parameter; the other tables' slots are made from the title's.
    ///
    /// Within a list, the same table holding the same descriptors is made
    /// once: its constant data is copied at submission either way, and the
    /// big tables the world binds would otherwise take hundreds of slots per
    /// draw, wrapping the dynamic slots onto lists not yet submitted.
    pub(crate) fn tables(
        &mut self,
        list: &HostList,
        plan: &TablePlan,
        compute: bool,
    ) -> Few<(u8, u32), 16> {
        let mut ts = TableSplit::begin();
        let mut fresh = [0u64; 4];
        let selected_slot = |mask: &[u64; 4], slot: u8| mask[usize::from(slot / 64)] & (1u64 << (slot % 64)) != 0;
        for group in &plan.groups {
            let slot = group.slot;
            let needs_snapshot = group.has_cbv
                || match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::Table(table)) => self.heap_of(table).is_some_and(|heap| {
                        heap.host()
                            .is_some_and(|host| group.needs_snapshot(heap, host.count(), table))
                    }),
                    _ => false,
                };
            if needs_snapshot {
                fresh[usize::from(slot / 64)] |= 1u64 << (slot % 64);
            }
        }
        // A table with a 16-bit float or signed buffer view at a place the
        // shader moves halves through is made afresh too, with that view in the unsigned
        // format of the same layout (`descriptor::host::half_view`); the title's own slot
        // keeps the title's format for the shaders that read it as floats.
        let half: Vec<(u8, u32)> = HALF_PLACES.with_borrow(|h| h.clone());
        for &(slot, at) in &half {
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            let Some(view) = crate::descriptor::view(table + u64::from(at) * 4) else {
                continue;
            };
            if crate::descriptor::host::half_view(&view).is_some() {
                fresh[usize::from(slot / 64)] |= 1u64 << (slot % 64);
            } else if let Some(format) = crate::descriptor::host::half_inexact(&view) {
                once!(
                    format,
                    "a shader moves a buffer's 16-bit channels as integers through a view whose values the console converts: they are read and written unconverted"
                );
            }
        }
        #[cfg(feature = "diagnostics")]
        ts.lap(0);
        for &(g, e) in &plan.direct {
            let group = &plan.groups[g];
            if !selected_slot(&fresh, group.slot) {
                #[cfg(feature = "diagnostics")]
                TableSplit::count(1);
                self.table_entry(list, &group.entries[e], compute);
            }
        }
        #[cfg(feature = "diagnostics")]
        ts.lap(1);
        let mut made = Few::default();
        for group in &plan.groups {
            #[cfg(feature = "diagnostics")]
            ts.lap(6);
            let slot = group.slot;
            if !selected_slot(&fresh, slot) {
                continue;
            }
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            let entries = &group.entries;
            let Some(heap) = self.heap_of(table) else {
                continue;
            };
            if heap.samplers() || (table - heap.start) % 32 != 0 {
                continue;
            }
            let Some(host) = heap.host() else {
                continue;
            };
            let mut selected: Vec<u32> = group
                .indexed
                .iter()
                .map(|index| {
                    let constant = self.user_value(
                        compute,
                        index.constant_slot,
                        RootType::Constants,
                        index.constant_dword,
                    );
                    // The shader adds i32 byte offsets and shifts by 5.
                    index.byte_offset.wrapping_add(constant << index.shift) / 32
                })
                .collect();
            selected.sort_unstable();
            selected.dedup();
            let n = (group.max_dword / 8).max(selected.last().copied().unwrap_or(0)) + 1;
            let last = table.checked_add(u64::from(n - 1) * 32);
            if n > crate::descriptor::host::DYNAMIC
                || last.and_then(|handle| heap.index(handle)).is_none()
            {
                once!(slot, n, "fresh descriptor table exceeds the available span");
                continue;
            }
            // The table and what its entries hold (record words).
            let key = {
                let mut h = RecordHash::default();
                for k in 0..n {
                    let at = table + u64::from(k) * 32;
                    // SAFETY: a descriptor slot in title memory.
                    h.add(unsafe { (at as *const [u32; 3]).read_unaligned() });
                }
                // A table made with unsigned twins is another table.
                let twins = half.iter().any(|&(s, _)| s == slot);
                (table, n, if twins { h.0 ^ 0x9e37_79b9_7f4a_7c15 } else { h.0 })
            };
            #[cfg(feature = "diagnostics")]
            {
                crate::drawmeter::hashed(crate::drawmeter::H::TableKey, u64::from(n) * 12, || {
                    let mut h = RecordHash::default();
                    for k in 0..n {
                        // SAFETY: as above.
                        h.add(unsafe { ((table + u64::from(k) * 32) as *const [u32; 3]).read_unaligned() });
                    }
                    h.0
                });
                crate::drawmeter::hashed(crate::drawmeter::H::FreshTables, 20, || {
                    crate::drawmeter::hash_with::<std::hash::BuildHasherDefault<crate::host::AddressHash>, _>(&key)
                });
            }
            #[cfg(feature = "diagnostics")]
            ts.lap(4);
            // Who reads of it, and as what, as far as [`readable`] goes by it.
            let reader = (std::ptr::from_ref(plan) as usize, plan.direct.len(), STORES.get(), TESTED_DEPTH.get().0);
            if let Some(known) = self.fresh_tables.get_mut(&key) {
                if known.part != self.part {
                    CUT_TABLES[1].fetch_add(1, Ordering::Relaxed);
                }
                let first = known.first;
                // (Fox T, `VICTORY_TABLE_NAMED_ONLY`) Slots this program reads
                // that the table was made without: made now (verify: only noted,
                // the table has all).
                let mut fill: Vec<u32> = Vec::new();
                if table_named_only() != 0
                    && let Some(built) = known.built.as_mut()
                {
                    let all: Vec<u32>;
                    let need: &[u32] = match named_need(group, n) {
                        Some(need) => need,
                        None => {
                            all = (0..n).collect();
                            &all
                        }
                    };
                    let missing: Vec<u32> = need.iter().copied().filter(|&k| !bit(built, k)).collect();
                    if !missing.is_empty() {
                        for &k in &missing {
                            set_bit(built, k);
                        }
                        named_count(1, 1);
                        named_count(2, missing.len() as u64);
                        if table_named_only() == 1 {
                            fill = missing;
                        }
                    }
                }
                if !fill.is_empty() {
                    let title_first = heap.index(table).filter(|first| first + n <= host.count());
                    self.build_slots(list, heap, host, table, first, slot, group, &selected, &half, title_first, &fill, &mut ts);
                }
                let Some(known) = self.fresh_tables.get_mut(&key) else { continue };
                if table_named_only() == 2
                    && let Some(built) = known.built.as_ref()
                {
                    // Every slot this program names ready, whatever path follows.
                    let short = match named_need(group, n) {
                        Some(need) => need.iter().filter(|&&k| !bit(built, k)).count(),
                        None => (0..n).filter(|&k| !bit(built, k)).count(),
                    };
                    named_count(3, short as u64);
                }
                // This reader had it brought up to date, and nothing in the
                // list changed since: nothing to do again.
                let once = ready_once() && selected.is_empty() && !group.has_uav;
                if once
                    && known.epoch == list.epoch()
                    && let Some((_, depth)) = known.ready.iter().find(|(r, _)| *r == reader)
                {
                    if *depth {
                        TESTED_DEPTH.set((reader.3, true));
                    }
                    made.push((slot, first * 32));
                    #[cfg(feature = "diagnostics")]
                    {
                        TableSplit::count(2);
                        ts.lap(2);
                    }
                    continue;
                }
                let depth_before = TESTED_DEPTH.get();
                TESTED_DEPTH.set((depth_before.0, false));
                for u in entries.iter().filter(|u| u.kind != ResourceType::Cbv) {
                    let handle = table + u64::from(u.table_offset_dwords) * 4;
                    let memo = if !tables_fast() || u.table_offset_dwords.is_multiple_of(8) {
                        self.entry_begin(list, handle, u.kind, false)
                    } else {
                        EntryMemo::Off
                    };
                    if matches!(memo, EntryMemo::Skip) {
                        continue;
                    }
                    let view = crate::descriptor::view(handle);
                    if let Some(view) = &view {
                        self.readable_once(list, u.kind, view, handle);
                    }
                    self.entry_end(list, memo, view.as_ref());
                }
                for k in selected {
                    if group.entry(k).is_some() {
                        continue;
                    }
                    let handle = table + u64::from(k) * 32;
                    if let Some(view) = crate::descriptor::view(handle)
                        && let Some(kind) = view_kind(&view)
                    {
                        self.readable_once(list, kind, &view, handle);
                    }
                }
                let depth = TESTED_DEPTH.get().1;
                TESTED_DEPTH.set((depth_before.0, depth_before.1 || depth));
                if once && let Some(known) = self.fresh_tables.get_mut(&key) {
                    // (The epoch as it is now: what this changed itself it
                    // need not do again.)
                    let epoch = list.epoch();
                    if known.epoch != epoch {
                        known.epoch = epoch;
                        known.ready.clear();
                    }
                    if known.ready.len() < 16 {
                        known.ready.push((reader, depth));
                    }
                }
                made.push((slot, first * 32));
                #[cfg(feature = "diagnostics")]
                {
                    TableSplit::count(3);
                    ts.lap(3);
                }
                continue;
            }
            let cache_slot = (key.2 as usize) % BIND_CACHE_SIZE;
            let cache_stamp = (bind_cache_on()
                && n <= BIND_CACHE_SLOTS
                && selected.is_empty()
                && !half.iter().any(|&(s, _)| s == slot)
                && entries
                    .iter()
                    .all(|u| u.table_offset_dwords.is_multiple_of(8))
                && table_named_only() == 0
                && crate::descriptor::fill::mode() == 0
                && !crate::descriptor::host::list_batch()
                && !crate::descriptor::host::list_hold())
            .then(|| BindTableStamp::new(list, host.id()));
            let cache_records = if let Some(stamp) = cache_stamp {
                let cached = self
                    .bind_tables
                    .as_ref()
                    .and_then(|cache| cache[cache_slot].as_ref());
                if let Some(cached) = cached
                    && cached.matches(stamp, (0..n).map(|k| bind_table_record(table, k)))
                    && crate::descriptor::bind_table_generation() == stamp.views
                {
                    let (first, textures) = (cached.first, cached.textures);
                    BIND_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                    #[cfg(feature = "diagnostics")]
                    ts.lap(4);
                    self.read_cached_bind_table(list, heap, host, table, n, group, textures);
                    made.push((slot, first * 32));
                    #[cfg(feature = "diagnostics")]
                    {
                        TableSplit::count(3);
                        ts.lap(3);
                    }
                    continue;
                }
                BIND_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
                Some((
                    stamp,
                    (0..n)
                        .map(|k| bind_table_record(table, k))
                        .collect::<Box<[_]>>(),
                ))
            } else {
                None
            };
            let Some(first) = host.dynamic(n).or_else(|| {
                crate::host::settle_for_fence();
                host.dynamic(n)
            }) else {
                // No room: the draw must not run with the title's own
                // offsets (slots never made for it); `bind` drops it.
                made.push((slot, u32::MAX));
                continue;
            };
            #[cfg(feature = "diagnostics")]
            ts.lap(4);
            #[cfg(feature = "diagnostics")]
            {
                TableSplit::count(4);
                if crate::copystep::list_meter() && !self.fresh_contents.insert((key.1, key.2)) {
                    TableSplit::count(7);
                }
                if crate::copystep::list_meter() {
                    cross_frame_seen(table, n, key.2);
                    self.rest_meter(list, table, n, slot);
                    // (b) Slots the program names (its used-resource list and
                    // the ones picked by a root constant) against those built.
                    let named = (0..n).filter(|&k| group.entry(k).is_some() || selected.binary_search(&k).is_ok()).count() as u64;
                    let i = if group.indexed.is_empty() { 0 } else { 3 };
                    NAMED[i].fetch_add(1, Ordering::Relaxed);
                    NAMED[i + 1].fetch_add(u64::from(n), Ordering::Relaxed);
                    NAMED[i + 2].fetch_add(named, Ordering::Relaxed);
                }
                // (Fox draw-cost) The meter's own work above, apart.
                ts.lap(5);
            }
            // (Fox T, `VICTORY_TABLE_NAMED_ONLY`) The slots made (as if, verify).
            let built = match named_need(group, n) {
                Some(need) if table_named_only() != 0 => {
                    let mut bits = vec![0u64; n.div_ceil(64) as usize];
                    for &k in need {
                        set_bit(&mut bits, k);
                    }
                    named_count(6, 1);
                    // (Verify) What the code reads past the table's slots (never
                    // made, as before), and what it reads that the used-resource
                    // list does not name.
                    if table_named_only() == 2
                        && let Some(named) = &group.named
                    {
                        named_count(4, named.iter().filter(|&&k| k >= n).count() as u64);
                        named_count(5, need.iter().filter(|&&k| group.entry(k).is_none()).count() as u64);
                        named_count(0, u64::from(n) - need.len() as u64);
                    }
                    Some(bits)
                }
                _ => None,
            };
            named_count(7, 1);
            self.fresh_tables.insert(key, FreshTable { first, part: self.part, epoch: 0, ready: Vec::new(), built });
            self.dynamic
                .push((std::ptr::from_ref(heap) as usize, host.id(), first, n));
            // The title's own slots of this table: what the draw reads of
            // them it brings up to date here, in the dynamic slots.
            let title_first = heap.index(table).filter(|first| first + n <= host.count());
            // They are such a table's, whatever they hold. (Of a big one,
            // which may lie over slots shaders pick by index, only the ones
            // the shader names.)
            if let Some(title) = title_first {
                for k in (0..n).filter(|&k| n <= 64 || group.entry(k).is_some()) {
                    host.slot_tabled(title + k);
                }
            }
            let all: Vec<u32>;
            let ks: &[u32] = match named_need(group, n) {
                Some(need) if table_named_only() == 1 => {
                    named_count(0, u64::from(n) - need.len() as u64);
                    need
                }
                _ => {
                    all = (0..n).collect();
                    &all
                }
            };
            self.build_slots(list, heap, host, table, first, slot, group, &selected, &half, title_first, ks, &mut ts);
            if let Some((stamp, records)) = cache_records
                && let Some(textures) = bind_table_textures(host, table, first, &records)
                && stamp == BindTableStamp::new(list, host.id())
            {
                let cache = self
                    .bind_tables
                    .get_or_insert_with(|| Box::new(std::array::from_fn(|_| None)));
                cache[cache_slot] = Some(CachedBindTable {
                    stamp,
                    records,
                    first,
                    textures,
                });
            }
            // (`VICTORY_TABLE_NAMED_ONLY=1`) The slots left as they are: of a
            // big table, a texture view's title slot is a table's all the
            // same, as building it says (`texture_slot_tabled`, not read).
            if ks.len() as u32 != n
                && n > 64
                && let Some(title) = title_first
            {
                for k in (0..n).filter(|k| ks.binary_search(k).is_err()) {
                    if crate::descriptor::view(table + u64::from(k) * 32).is_some_and(|v| crate::descriptor::host::is_texture_view(&v)) {
                        host.texture_slot_tabled(title + k, false);
                    }
                }
            }
            made.push((slot, first * 32));
            #[cfg(feature = "diagnostics")]
            ts.lap(10);
        }
        #[cfg(feature = "diagnostics")]
        ts.lap(6);
        made
    }

    /// A different title address uses the same dynamic descriptors. Bring
    /// its reads up to date and account for its own slots in the title heap.
    #[allow(clippy::too_many_arguments)]
    fn read_cached_bind_table(
        &mut self,
        list: &HostList,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        table: u64,
        n: u32,
        group: &TableGroup,
        textures: u64,
    ) {
        let title_first = heap.index(table).filter(|first| first + n <= host.count());
        for k in 0..n {
            if let Some(title) = title_first {
                host.slot_tabled(title + k);
            }
            if textures & (1 << k) == 0 {
                continue;
            }
            let handle = table + u64::from(k) * 32;
            let used = group.entry(k);
            if let Some(u) = used
                && let Some(view) = crate::descriptor::view(handle)
            {
                self.readable_once(list, u.kind, &view, handle);
            }
            if let Some(title) = title_first {
                host.texture_slot_tabled(title + k, used.is_some());
                if used.is_some() {
                    host.mirror_after(list, title + k, handle);
                }
            }
        }
    }

    /// The slots `ks` of the table at `table` made afresh at dynamic slot
    /// `first` (`State::tables`): views copied or made, and what the draw
    /// reads of them made readable.
    #[allow(clippy::too_many_arguments)]
    fn build_slots(
        &mut self,
        list: &HostList,
        heap: &'static crate::descriptor::Heap,
        host: &'static crate::descriptor::host::HostHeap,
        table: u64,
        first: u32,
        slot: u8,
        group: &TableGroup,
        selected: &[u32],
        half: &[(u8, u32)],
        title_first: Option<u32>,
        ks: &[u32],
        #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))] ts: &mut TableSplit,
    ) {
        let list_views = crate::descriptor::host::list_views();
        if self.recording == 0 {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            self.recording = NEXT.fetch_add(1, Ordering::Relaxed);
        }
        let recording = self.recording;
        #[cfg(feature = "diagnostics")]
        ts.lap(4);
        let fast = tables_fast();
        let legacy_batch = crate::descriptor::host::list_batch();
        let hold_on_list = legacy_batch || crate::descriptor::host::list_hold();
        let batching = fast || hold_on_list;
        let mut batch = std::mem::take(&mut self.copy_batch);
        batch.now = !fast && !legacy_batch;
        batch.hold_on_list = hold_on_list;
        // The whole range unless `ks` says otherwise
        // (`VICTORY_TABLE_NAMED_ONLY`): a shader may index past the entries
        // its used-resource list names (descriptor arrays).
        for &k in ks {
            #[cfg(feature = "diagnostics")]
            {
                TableSplit::count(5);
                ts.lap(10);
            }
            let index = first + k;
            // A view this list has made before: its descriptor copied,
            // and nothing more if nothing changed in the list since.
            if list_views
                && !half.contains(&(slot, k * 8))
                && let Some(words) = crate::descriptor::record_at(table + u64::from(k) * 32)
                && let Some(mut listed) = if crate::descriptor::fill::mode() == 1 {
                    // (Fox fill-off-recorders) Made and copied by threads of ours.
                    host.make_listed_aside(recording, words, index, &list.fills())
                } else if batching {
                    host.make_listed_batched(recording, words, index, &mut batch)
                } else {
                    host.make_listed(recording, words, index)
                }
            {
                // (`VICTORY_FILL_ASIDE=2`) Made here; made again by a thread of ours and compared.
                if crate::descriptor::fill::mode() == 2
                    && let Some(view) = crate::descriptor::host::listed_view(recording, words)
                {
                    list.fills().push(crate::descriptor::fill::Job::Check { heap: host, index, view });
                }
                #[cfg(feature = "diagnostics")]
                ts.lap(7);
                let kind = group
                    .entry(k)
                    .map(|u| u.kind)
                    .or_else(|| selected.binary_search(&k).ok().and(listed.kind));
                let was = (listed.ready, listed.tabled);
                if let Some(kind) = kind {
                    let tested = TESTED_DEPTH.get();
                    // (Fox T, `VICTORY_LIST_ALIAS_EXACT=1`) A view of an aliased
                    // texture is not known ready by the epoch: its copy follows
                    // the source's writes (`crate::texture::alias`).
                    let alias_view = (kind == ResourceType::Srv
                        && list_alias_exact()
                        && listed.ready.0 == list.epoch()
                        && listed.ready.1 == tested.0)
                        .then(|| crate::descriptor::host::listed_view(recording, words))
                        .flatten()
                        .filter(aliased_view);
                    if let Some(view) = alias_view {
                        let (epoch, steps) = (list.epoch(), list.deferred_steps());
                        TESTED_DEPTH.set((tested.0, false));
                        readable(list, kind, &view, 0);
                        let depth = TESTED_DEPTH.get().1;
                        TESTED_DEPTH.set((tested.0, tested.1 || depth));
                        LIST_ALIAS[0].fetch_add(1, Ordering::Relaxed);
                        if list.epoch() != epoch || list.deferred_steps() != steps {
                            // The skip would have read stale texels.
                            LIST_ALIAS[1].fetch_add(1, Ordering::Relaxed);
                            listed.ready = (list.epoch(), tested.0, depth);
                            static SAID: AtomicU64 = AtomicU64::new(0);
                            if SAID.fetch_add(1, Ordering::Relaxed) < 30 {
                                #[cfg(feature = "diagnostics")]
                                let pipeline = crate::pipeline::label(self.pipeline as This);
                                #[cfg(not(feature = "diagnostics"))]
                                let pipeline = "";
                                tracing::warn!(
                                    view = %alias_label(&view),
                                    %pipeline,
                                    "an aliased texture's copy redone where the list's views took it as ready (VICTORY_LIST_ALIAS_EXACT): without it this draw reads the copy as it was"
                                );
                            }
                        }
                    } else if kind == ResourceType::Srv && listed.ready.0 == list.epoch() && listed.ready.1 == tested.0 {
                        #[cfg(feature = "diagnostics")]
                        crate::drawmeter::add(crate::drawmeter::C::ReadySkips, 1);
                        if listed.ready.2 {
                            TESTED_DEPTH.set((tested.0, true));
                        }
                    } else {
                        #[cfg(feature = "diagnostics")]
                        crate::drawmeter::add(crate::drawmeter::C::ReadyRuns, 1);
                        // (Fox T, `VICTORY_TABLE_MEMO_SLOTS`) The same entry made
                        // readable earlier in the list, nothing changed since.
                        let handle = table + u64::from(k) * 32;
                        let memo = if table_memo_slots() {
                            self.entry_begin(list, handle, kind, false)
                        } else {
                            EntryMemo::Off
                        };
                        if !matches!(memo, EntryMemo::Skip)
                            && let Some(view) = crate::descriptor::host::listed_view(recording, words)
                        {
                            let _ = crate::residency::take_staging_deferred();
                            let tested = TESTED_DEPTH.get();
                            TESTED_DEPTH.set((tested.0, false));
                            self.readable_once(list, kind, &view, 0);
                            let depth = TESTED_DEPTH.get().1;
                            TESTED_DEPTH.set((tested.0, tested.1 || depth));
                            self.entry_end(list, memo, Some(&view));
                            if kind == ResourceType::Srv && !crate::residency::take_staging_deferred() {
                                listed.ready = (list.epoch(), tested.0, depth);
                            }
                        }
                    }
                }
                #[cfg(feature = "diagnostics")]
                ts.lap(8);
                if let Some(title) = title_first
                    && listed.texture
                    && listed.tabled != Some((title + k, kind.is_some()))
                {
                    listed.tabled = Some((title + k, kind.is_some()));
                    host.texture_slot_tabled(title + k, kind.is_some());
                    if kind.is_some() {
                        host.mirror_after(list, title + k, table + u64::from(k) * 32);
                    }
                }
                if was != (listed.ready, listed.tabled) {
                    crate::descriptor::host::note_listed(recording, words, listed);
                }
                #[cfg(feature = "diagnostics")]
                {
                    TableSplit::count(6);
                    ts.lap(9);
                }
                continue;
            }
            let used = group.entry(k);
            match crate::descriptor::view(table + u64::from(k) * 32) {
                Some(View::Constant(address, size)) => {
                    #[cfg(feature = "diagnostics")]
                    let started = crate::drawmeter::on().then(std::time::Instant::now);
                    let slot = (std::ptr::from_ref(heap) as usize, index);
                    // (Fox draw-cost, `VICTORY_CONST_DEDUP`) Through
                    // `table_constants`; without the switch the same steps as
                    // `scratch_held` and `defer_constants` made.
                    let Some(((buffer, gpu), _shared)) = list.table_constants(address as *const u8, size as usize, slot) else {
                        host.make_null(index);
                        continue;
                    };
                    host.constant_at(index, &buffer, gpu, size);
                    #[cfg(feature = "diagnostics")]
                    if let Some(started) = started {
                        use crate::drawmeter::{C, add};
                        add(C::TableCbv, 1);
                        add(C::TableCbvBytes, u64::from(size));
                        add(C::TableCbvNs, started.elapsed().as_nanos() as u64);
                        if address % 256 == 0 {
                            add(C::TableCbvAligned, 1);
                        }
                        if list.constants_seen(address, u64::from(size)) {
                            add(C::TableCbvRepeat, 1);
                            add(C::TableCbvRepeatBytes, u64::from(size));
                        }
                    }
                }
                Some(view) => {
                    // The unsigned twin where the shader moves halves.
                    let twin = if half.contains(&(slot, k * 8)) {
                        crate::descriptor::host::half_view(&view)
                    } else {
                        None
                    };
                    // (Fox fill-off-recorders, `VICTORY_FILL_ASIDE`) Made by a
                    // thread of ours; verify: made here, and again there to compare.
                    let made_view = match twin {
                        Some(twin) => {
                            HALF_VIEWS_SHOWN.fetch_add(1, Ordering::Relaxed);
                            twin
                        }
                        None => view.clone(),
                    };
                    match crate::descriptor::fill::mode() {
                        1 => list.fills().push(crate::descriptor::fill::Job::MakeAt { heap: host, index, view: made_view }),
                        2 => {
                            host.make_at(index, &made_view);
                            list.fills().push(crate::descriptor::fill::Job::Check { heap: host, index, view: made_view });
                        }
                        _ => host.make_at(index, &made_view),
                    }
                    let kind = used.map(|u| u.kind).or_else(|| {
                        selected.binary_search(&k).ok().and_then(|_| view_kind(&view))
                    });
                    if let Some(kind) = kind {
                        let handle = table + u64::from(k) * 32;
                        let memo = if table_memo_slots() {
                            self.entry_begin(list, handle, kind, false)
                        } else {
                            EntryMemo::Off
                        };
                        if !matches!(memo, EntryMemo::Skip) {
                            self.readable_once(list, kind, &view, 0);
                            self.entry_end(list, memo, Some(&view));
                        }
                    }
                    // The title's slot is a table's: out of the queue
                    // of textures picked by index if the draw read it
                    // (its texture is up to date now), and made in
                    // place as the texture pass would have made it,
                    // for a shader that picks it by index all the same.
                    if let Some(title) = title_first
                        && crate::descriptor::host::is_texture_view(&view)
                    {
                        host.texture_slot_tabled(title + k, kind.is_some());
                        if kind.is_some() {
                            host.mirror_after(list, title + k, table + u64::from(k) * 32);
                        }
                    }
                }
                None => {
                    host.make_null(index);
                    if used.is_some() {
                        once!(slot, "a table entry without a view");
                    }
                }
            }
        }
        if batching {
            crate::descriptor::host::flush_copies(&mut batch, fast);
            for resource in batch.keep.drain(..) {
                list.keep(&resource);
            }
        }
        self.copy_batch = batch;
    }

    /// (Fox draw-cost, meter) A new table at `table` (`n` slots, root slot
    /// `slot`): how many of its slots are constant buffer views, and whether
    /// the rest of it (every other slot's record, and where the constant
    /// views are) was a new table's earlier in this list, in the same epoch,
    /// or the last new table's at this root slot.
    #[cfg(feature = "diagnostics")]
    fn rest_meter(&mut self, list: &HostList, table: u64, n: u32, slot: u8) {
        use crate::drawmeter::{C, add};
        let mut h = RecordHash::default();
        let mut cbvs = 0u64;
        for k in 0..n {
            let at = table + u64::from(k) * 32;
            if matches!(crate::descriptor::view(at), Some(crate::descriptor::View::Constant(..))) {
                cbvs += 1;
                h.add([0xC0B5, k, 0]);
            } else {
                // SAFETY: a descriptor slot in title memory, as `tables` reads it.
                h.add(unsafe { (at as *const [u32; 3]).read_unaligned() });
            }
        }
        let key = (n, h.0);
        add(C::RestTables, 1);
        add(C::RestSlots, u64::from(n));
        add(C::RestCbvSlots, cbvs);
        add([C::RestCbv0, C::RestCbv1, C::RestCbv2, C::RestCbv3, C::RestCbv4][cbvs.min(4) as usize], 1);
        if self.rest_seen.is_empty() {
            add(C::RestLists, 1);
        }
        let epoch = list.epoch();
        match self.rest_seen.get(&key) {
            Some(&e) => {
                add(C::RestRepeat, 1);
                add(C::RestRepeatSlots, u64::from(n) - cbvs);
                if e == epoch {
                    add(C::RestRepeatEpoch, 1);
                }
                if cbvs == 0 {
                    add(C::RestRepeatNoCbv, 1);
                }
            }
            None => {
                add(C::RestFirst, 1);
                self.rest_seen.insert(key, epoch);
            }
        }
        if self.rest_last.insert(slot, key) == Some(key) {
            add(C::RestSameAsLast, 1);
        }
    }

    /// The first draws, at debug level: what they bind and read
    /// (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    fn trace(&self, kind: &str, count: u32, first: u32) {
        static TRACED: AtomicU64 = AtomicU64::new(0);
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let listed = crate::capture::listed(crate::queue::presented() + 1);
        let logged = listed || TRACED.fetch_add(1, Ordering::Relaxed) < 64;
        let targets: Vec<String> = self
            .targets
            .iter()
            .filter_map(|&t| crate::resource::host_made(t as This))
            .map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
            })
            .collect();
        let v = self.vertex[0];
        let line = format!(
            "{kind} {count} from {first} topology {} pipeline {:#x} targets {targets:?} vb {:#x}+{} stride {} reads {:?}",
            self.topology,
            self.pipeline,
            v.address,
            v.size,
            v.stride,
            self.reads(false)
        );
        if logged {
            tracing::debug!("draw {line}");
        }
        let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
        if frame.len() < 256 {
            frame.push(line);
        }
    }

    /// What a draw's shaders read, one line per used resource (diagnostics
    /// builds).
    #[cfg(feature = "diagnostics")]
    fn reads(&self, compute: bool) -> Vec<String> {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return vec!["no host pipeline".into()];
        };
        let mut out = Vec::new();
        for stage in &p.stages {
            let t = stage.translated();
            for u in &t.used {
                let what = match (u.root, self.roots_ref(compute).get(usize::from(u.slot))) {
                    (RootType::Table, Some(Root::Table(table))) => {
                        let handle = table + u64::from(u.table_offset_dwords) * 4;
                        describe(crate::descriptor::view(handle).as_ref())
                    }
                    (root, _) => format!("{root:?}"),
                };
                out.push(format!(
                    "{} {:?} s{}+{}: {what}",
                    stage.shader.hash, u.kind, u.slot, u.table_offset_dwords
                ));
            }
        }
        out
    }

    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        self.window = None;
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        let ready = self.prepare(list, false);
        // A pipeline with the rectangle geometry stage draws the title's
        // vertices as they are; any other gets its rectangles expanded.
        let rects = self.topology == RECTANGLES && !self.completes_rects();
        let ran = ready && (!rects || self.rectangles(list, vertices, first));
        if ran {
            // Rectangles were expanded into their own vertex buffers.
            let (count, from) = if rects {
                (vertices / 3 * 6, 0)
            } else {
                (vertices, first)
            };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("draw {count}x{instances}"), false));
            #[cfg(feature = "diagnostics")]
            list.pass_begin(crate::host::passtimes::Kind::Draw, || crate::pipeline::label(self.pipeline as This));
            // (fox DLSS) With the 1440p output, the frontend's legacy 4K
            // projection lands on the 1440p target.
            let frontend = if count == 3 && instances == 1 { self.native_frontend_viewport() } else { None };
            if let Some(viewport) = frontend {
                viewports(list, &[viewport]);
            }
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawInstanced(count, instances, from, first_instance)
            };
            if frontend.is_some() {
                viewports(list, &self.viewports);
            }
            #[cfg(feature = "diagnostics")]
            list.pass_end();
            self.drew(crate::pipeline::host_pipeline(self.pipeline as This));
            DRAWN.fetch_add(1, Ordering::Relaxed);
        }
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// Whether the bound pipeline completes rectangles itself, in the
    /// geometry stage rectangle pipelines get (`HostPipeline::rects`).
    fn completes_rects(&self) -> bool {
        crate::pipeline::host_pipeline(self.pipeline as This).is_some_and(|p| p.rects)
    }

    /// (fox DLSS) With a 1440p output (`VICTORY_NATIVE_1440P=1`, set by the
    /// runner when it patches the image for it): the frontend's last triangle
    /// is drawn in output pixels, but some screens project it against the
    /// legacy 3840x2160 canvas; for that draw the viewport is the canvas, so
    /// that the projection lands on the 2560x1440 target. The scissor and
    /// target stay 1440p. From foxhound (there from DexNom's fork,
    /// `State::native_frontend_viewport`, GPL-3.0-or-later).
    fn native_frontend_viewport(&self) -> Option<D3D12_VIEWPORT> {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ENABLED
            .get_or_init(|| victory_core::env::var("VICTORY_NATIVE_1440P").as_deref() == Ok("1"))
            || self.depth != 0
        {
            return None;
        }
        let [viewport] = self.viewports.as_slice() else {
            return None;
        };
        if (viewport.TopLeftX, viewport.TopLeftY, viewport.Width, viewport.Height) != (0.0, 0.0, 2560.0, 1440.0) {
            return None;
        }
        let pipeline = crate::pipeline::host_pipeline(self.pipeline as This)?;
        if !pipeline.stages.iter().any(|stage| stage.shader.hash == "0602c2384acbb3b2")
            || !pipeline.stages.iter().any(|stage| stage.shader.hash == "a78d088fa55aa495")
        {
            return None;
        }
        let Root::Table(table) = self.roots_ref(false).first()? else {
            return None;
        };
        let View::Constant(address, 480) = crate::descriptor::view(table.checked_add(64)?)? else {
            return None;
        };
        let mut matrix = [0u8; 64];
        if !crate::host::read_into(address.checked_add(64)? as *const u8, &mut matrix) {
            return None;
        }
        #[rustfmt::skip]
        let legacy_projection: [f32; 16] = [
            2.0 / 3840.0, 0.0, 0.0, 0.0,
            0.0, -2.0 / 2160.0, 0.0, 0.0,
            0.0, 0.0, -1.0, 0.0,
            -1.0, 1.0, 0.0, 1.0,
        ];
        if !matrix.as_chunks::<4>().0.iter().zip(legacy_projection).all(|(word, expected)| f32::from_le_bytes(*word) == expected) {
            return None;
        }
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::info!("the frontend's legacy 4K projection drawn on the 1440p target"));
        Some(D3D12_VIEWPORT { Width: 3840.0, Height: 2160.0, ..*viewport })
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    fn rectangles(&self, list: &HostList, count: u32, first: u32) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let rects = u64::from(count / 3);
        for slot in 0..32 {
            let elements: Vec<(u32, u32)> = p
                .inputs
                .iter()
                .filter(|e| e.slot == slot && !e.per_instance)
                .map(|e| (e.offset, e.format))
                .collect();
            if elements.is_empty() {
                continue;
            }
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let from = v.address + u64::from(first) * stride;
            if v.address == 0
                || stride == 0
                || u64::from(first + count) * stride > u64::from(v.size)
                || crate::shadow::find(from, rects * 3 * stride).is_none()
            {
                once!(slot, "rectangle vertices outside their buffer");
                return false;
            }
            let Some((gpu, to)) = list.scratch(rects * 6 * stride) else {
                return false;
            };
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from, n * 3 * stride, move || {
                // The vertices are read through the kernel, at submission; in
                // place only if that fails, with no change of mapping under
                // the read (see `crate::watch::title_memory_reading`): while
                // the world streams a change is under way most of the time,
                // and this is the thread that submits.
                let mut read = vec![0u8; n * 3 * stride];
                let held = (!crate::host::read_into(from as *const u8, &mut read)).then(crate::watch::title_memory_reading);
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded) and the scratch memory is the list's.
                let (src, dst) = unsafe {
                    (
                        if held.is_some() { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) } else { &read[..] },
                        std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride),
                    )
                };
                crate::primitive::expand_rects(src, dst, stride, &elements);
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: (rects * 6 * stride as u64) as u32,
                StrideInBytes: v.stride,
            };
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.list.IASetVertexBuffers(slot, Some(&[view])) };
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        self.window = None;
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // Indexed rectangles are drawn by the rectangle geometry stage
        // alone (nothing expands them on the CPU).
        let lost = self.topology == RECTANGLES && !self.completes_rects();
        if lost {
            once!("indexed rectangles not drawn");
        }
        let ran = !lost && self.prepare(list, true);
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("indexed {indices}x{instances}"), false));
            #[cfg(feature = "diagnostics")]
            list.pass_begin(crate::host::passtimes::Kind::Draw, || crate::pipeline::label(self.pipeline as This));
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawIndexedInstanced(indices, instances, first, base, first_instance)
            };
            #[cfg(feature = "diagnostics")]
            list.pass_end();
            self.drew(crate::pipeline::host_pipeline(self.pipeline as This));
            DRAWN.fetch_add(1, Ordering::Relaxed);
        }
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

impl State {
    /// Shaders that can write buffers were recorded: arguments may be others
    /// from here on.
    fn buffers_written(&mut self) {
        match &mut self.batch {
            Some(batch) if batches() == 2 => batch.wrote = true,
            batch => *batch = None,
        }
    }

    /// A draw with the pipeline `p` was recorded (as [`State::buffers_written`]
    /// if its shaders can store to buffers).
    fn drew(&mut self, p: Option<&HostPipeline>) {
        #[cfg(feature = "diagnostics")]
        if crate::drawmeter::on() {
            crate::cover::draw(
                self.pipeline as This,
                self.targets.first().copied(),
                self.viewports.first().map(|v| (v.TopLeftX, v.TopLeftY, v.Width, v.Height)),
                self.scissors.first().map(|r| (r.left, r.top, r.right, r.bottom)),
            );
        }
        if p.is_none_or(|p| p.stages.iter().any(|stage| stage.translated().stores)) {
            self.batch = None;
        }
    }

    /// A buffer was copied to: what was clamped of it ahead is clamped anew.
    pub(crate) fn copied(&mut self) {
        self.window = None;
        self.batch = None;
    }

    /// The title waits for earlier work (a barrier or a pipeline sync).
    pub(crate) fn synced(&mut self) {
        if self.batch.as_ref().is_some_and(|b| b.wrote) {
            self.batch = None;
        }
    }

    /// Where the clamped record of `kind` at `arguments` of the copy `args`
    /// is, from the open batch or a new one ([`batches`]). `None` if it
    /// cannot be clamped in one.
    fn batched(
        &mut self,
        list: &HostList,
        args: &std::sync::Arc<crate::shadow::Shadow>,
        arguments: u64,
        kind: u32,
    ) -> Option<(ID3D12Resource, u64)> {
        const BATCH_USE: usize = usize::MAX - 0x78;
        const DISPATCH: u32 = 2;
        // Another host list, or this one after its reset ([`windows`]).
        if list.first_use(BATCH_USE) {
            self.batch = None;
        }
        // A draw after dispatches waits for them.
        if kind != DISPATCH {
            self.synced();
        }
        let (id, offset) = (args.id(), args.offset(arguments));
        if let Some(b) = &mut self.batch
            && let Some(at) = b.table.place(id, offset, kind)
        {
            crate::framelog::add(crate::framelog::T::ClampsSkipped, 1);
            return Some((b.scratch.clone(), at));
        }
        self.batch = None;
        #[cfg(feature = "diagnostics")]
        list.pass_begin(crate::host::passtimes::Kind::Clamp, || std::sync::Arc::from("indirect arguments clamped in a batch (VICTORY_INDIRECT_BATCH)"));
        let opened = crate::indirect::open_batch(list, (id, &args.buffer), &argument_copies(args));
        #[cfg(feature = "diagnostics")]
        list.pass_end();
        let (mut table, scratch) = opened?;
        self.host_pipeline = 0;
        self.host_roots[1] = 0;
        let at = table.place(id, offset, kind)?;
        self.batch = Some(Batch { table, scratch: scratch.clone(), wrote: false });
        Some((scratch, at))
    }

    /// Indirect execution of a one-argument signature of `kind` (PC
    /// numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch) with
    /// records `stride` bytes apart at title address `arguments`, and the
    /// record count at `count` if the title gives one: the GPU reads them
    /// from the buffer's host copy, where earlier dispatches may have
    /// written them. False if it cannot run on the host.
    pub(crate) fn execute_indirect(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
    ) -> bool {
        // (Coder W, diagnostics) Where a call's time goes (`crate::copystep::ei_split`).
        #[cfg(feature = "diagnostics")]
        let mut split = crate::copystep::EiSplit::begin();
        // Skip before the argument clamp can mutate the indirect buffer.
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_skipped(self.pipeline as This) {
            crate::pipeline::note_work_drop(self.pipeline as This, "skipped by shader hash");
            crate::pipeline::note_drop(self.pipeline as This);
            return false;
        }
        if crate::pipeline::is_builder(self.pipeline as This) && !crate::pipeline::builder_runs() {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_work_drop(self.pipeline as This, "ray-tracing structure builder blocked");
            return false;
        }
        const DRAW: u32 = 0;
        const INDEXED: u32 = 1;
        const DISPATCH: u32 = 2;
        const MESH: u32 = 10;
        #[cfg(feature = "diagnostics")]
        let why = |what: &str| crate::pipeline::note_why(format!("indirect kind {kind}: {what}"));
        #[cfg(not(feature = "diagnostics"))]
        let why = |_: &str| {};
        let Some(p) = crate::pipeline::work_pipeline(self.pipeline as This, None) else {
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                crate::pipeline::note_family(self.pipeline as This, true, false);
            }
            return false;
        };
        #[cfg(feature = "diagnostics")]
        crate::pipeline::note_family(self.pipeline as This, true, true);
        #[cfg(feature = "diagnostics")]
        split.part(0);
        // Indirect rectangles (the title's tiled lighting, 256
        // indirect draws a frame, makes their corners from the vertex
        // number) are completed by the pipeline's geometry stage: the
        // arguments stay the title's, three vertices a rectangle. They
        // cannot be expanded on the CPU, which does not know their count.
        // shortcut: in a pipeline without that stage, a rectangle with no
        // per-vertex inputs is drawn as its first triangle (three vertices,
        // half of it), and one with vertex buffers is not drawn.
        let made_rects = !p.rects
            && kind == DRAW
            && self.topology == RECTANGLES
            && !p.inputs.iter().any(|e| !e.per_instance);
        if made_rects {
            once!("indirect rectangles without vertex inputs drawn as their first triangle");
        }
        let matches_kind = match kind {
            DRAW | INDEXED => {
                (self.topology != RECTANGLES || made_rects || p.rects) && !p.compute && !p.mesh
            }
            MESH => !p.compute && p.mesh,
            DISPATCH => p.compute,
            _ => false,
        };
        if !matches_kind {
            why(&format!(
                "pipeline mismatch (compute {}, mesh {}, topology {})",
                p.compute, p.mesh, self.topology
            ));
            return false;
        }
        let len = u64::from(stride) * u64::from(max.max(1));
        let Some(args) = crate::shadow::find_any(arguments, len) else {
            why("arguments outside title buffers");
            return false;
        };
        let counter = match count {
            Some(at) => match crate::shadow::find_any(at, 4) {
                Some(s) => Some((s, at)),
                None => {
                    why("count outside title buffers");
                    return false;
                }
            },
            None => None,
        };
        #[cfg(feature = "diagnostics")]
        split.part(1);
        let Some(signature) = matches!(kind, DRAW | INDEXED | DISPATCH | MESH)
            .then(|| host_signature(kind, stride))
            .flatten()
        else {
            why("no host signature");
            return false;
        };
        if kind == MESH && (mesh_test() == 1 || !mesh_kept(self.pipeline)) {
            why("mesh draws are switched off (VICTORY_MESH_TEST=skip)");
            return false;
        }
        #[cfg(feature = "diagnostics")]
        split.part(2);
        // (`VICTORY_GROUPS_SPLIT=1`) One dispatch record without a count, of a program that
        // reads its groups before: clamped alone as parts of at most 65,535 groups in X
        // (`crate::indirect::bound_split`), executed one by one below.
        let split_word = (kind == DISPATCH && max == 1 && count.is_none() && victory_shader::emit::groups_split())
            .then(|| compute_word(p, victory_shader::emit::USER_GROUP_OFFSET))
            .flatten()
            .filter(|_| victory_shader::emit::groups_split_mode() == 1 || split_this(list, p.pso.as_raw() as usize));
        let parts = groups_parts();
        let presplit = if split_word.is_some() {
            self.batch = None;
            self.window = None;
            args.refresh(list, arguments, len);
            let Some(bounded) = crate::indirect::bound_split(list, (&args.buffer, args.offset(arguments)), (stride, parts)) else {
                why("not bounded in parts (no clamp, or arguments not 4-byte aligned)");
                return false;
            };
            self.host_pipeline = 0;
            self.host_roots[1] = 0;
            Some((bounded, 0))
        } else {
            None
        };
        // One record without a count: clamped in a batch (`batches`).
        let batch = if presplit.is_none() && batches() > 0 && max == 1 && count.is_none() {
            #[cfg(feature = "diagnostics")]
            crate::host::refresh_kind(6);
            args.refresh(list, arguments, len);
            self.batched(list, &args, arguments, kind)
        } else {
            None
        };
        if batch.is_some() {
            self.window = None;
        }
        // A window of records clamped in one pass (`windows`): for single
        // records without a count buffer, drawn by shaders that store to no
        // buffer. Anything else ends the window: it uses the scratch buffer
        // or may write the arguments.
        const WINDOW_USE: usize = usize::MAX - 0x77;
        let offset = args.offset(arguments);
        let windowed = windows()
            && presplit.is_none()
            && kind != DISPATCH
            && max == 1
            && count.is_none()
            && !p.stages.iter().any(|stage| stage.translated().stores);
        // Another host list (a new one after a cut, or this one after its
        // reset) has another scratch buffer, or this one's with old bytes.
        if !windowed || list.first_use(WINDOW_USE) {
            self.window = None;
        }
        let same = |w: &Window| w.copy == args.id() && w.kind == kind && w.stride == stride;
        let hit = self
            .window
            .as_ref()
            .filter(|w| same(w) && offset >= w.base)
            .filter(|w| (offset - w.base) % u64::from(w.step) == 0 && (offset - w.base) / u64::from(w.step) < u64::from(w.records))
            .map(|w| (w.scratch.clone(), offset - w.base));
        if hit.is_some() {
            crate::framelog::add(crate::framelog::T::ClampsSkipped, 1);
        }
        let (bounded, at) = match presplit.or(batch).or(hit) {
            Some(hit) => hit,
            None => {
                // A record a short step after the last window's last one
                // (the same step as that window's, if it had one): the
                // title walks the buffer, so the ones that step apart
                // after it are clamped with it.
                let (step, records) = match &self.window {
                    Some(w) if windowed && same(w) => {
                        let last = w.base + u64::from(w.records - 1) * u64::from(w.step);
                        let step = offset.saturating_sub(last);
                        let walks = step >= u64::from(stride)
                            && step <= 256
                            && step % 4 == 0
                            && (w.records == 1 || step == u64::from(w.step));
                        if walks {
                            let fit = (args.left(arguments) / step).min(WINDOW_MOST) as u32;
                            (step as u32, (if w.records == 1 { 16 } else { w.records * 2 }).min(fit).max(1))
                        } else {
                            (stride, max)
                        }
                    }
                    _ => (stride, max),
                };
                #[cfg(feature = "diagnostics")]
                crate::host::refresh_kind(6);
                args.refresh(list, arguments, len.max(u64::from(step) * u64::from(records)));
                if let Some((s, at)) = &counter {
                    #[cfg(feature = "diagnostics")]
                    crate::host::refresh_kind(6);
                    s.refresh(list, *at, 4);
                }
                // Bounded first: the clamp binds a compute pipeline of its
                // own and copies clamped active records into a scratch
                // buffer at offset 0.
                let count_arg = counter.as_ref().map(|(s, at)| (&s.buffer, s.offset(*at)));
                // More than the record asked for: a window clamped ahead,
                // whose unfilled slots must not spend the list's budget.
                #[cfg(feature = "diagnostics")]
                list.pass_begin(crate::host::passtimes::Kind::Clamp, || {
                    std::sync::Arc::from(if windowed && records > 1 {
                        "indirect arguments clamped in a window (VICTORY_INDIRECT_WINDOW)"
                    } else {
                        "indirect arguments clamped on their own"
                    })
                });
                let bounded = if windowed && records > 1 {
                    crate::indirect::bound_ahead(list, (&args.buffer, offset), (kind, step, records))
                } else {
                    crate::indirect::bound(list, (&args.buffer, offset), count_arg, (kind, step, records))
                };
                #[cfg(feature = "diagnostics")]
                list.pass_end();
                let Some(bounded) = bounded else {
                    self.window = None;
                    why("not bounded (no clamp, or arguments not 4-byte aligned)");
                    return false;
                };
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
                self.window = windowed.then(|| Window {
                    copy: args.id(),
                    kind,
                    stride,
                    step,
                    base: offset,
                    records,
                    scratch: bounded.clone(),
                });
                (bounded, 0)
            }
        };
        #[cfg(feature = "diagnostics")]
        split.part(3);
        let ran = match kind {
            DRAW | INDEXED => self.prepare(list, kind == INDEXED),
            MESH => self.prepare_for(list, false, true),
            DISPATCH => self.bind(list, p, true) && (!self.planes_due(list) || self.bind(list, p, true)),
            _ => false,
        };
        #[cfg(feature = "diagnostics")]
        split.part(4);
        if !ran {
            #[cfg(feature = "diagnostics")]
            if kind != DRAW && kind != INDEXED && !crate::pipeline::is_builder(self.pipeline as This) {
                crate::cover::dropped(self.pipeline as This, if kind == DISPATCH { "indirect dispatch: bind failed" } else { "indirect mesh: prepare failed" }, None, Some((p, &self.table_roots(kind == DISPATCH))));
            }
            why("prepare failed");
            return false;
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            self.op_text(format!("indirect kind {kind} max {max} at {arguments:#x}"), kind == DISPATCH)
        });
        #[cfg(feature = "diagnostics")]
        list.ran_indirect(p.pso.as_raw() as usize, &p.name, kind, max, &self.user);
        if kind == MESH {
            self.mesh_scissor(list, true);
        }
        #[cfg(feature = "diagnostics")]
        list.pass_begin(
            match kind {
                DISPATCH => crate::host::passtimes::Kind::IndirectDispatch,
                MESH => crate::host::passtimes::Kind::IndirectMesh,
                _ => crate::host::passtimes::Kind::IndirectDraw,
            },
            || crate::pipeline::label(self.pipeline as This),
        );
        // SAFETY: an open list with everything set; the scratch buffer and
        // host copies are kept alive by the list, and the signature is cached.
        match split_word {
            // (`VICTORY_GROUPS_SPLIT`) The parts, each told the groups before it.
            Some((param, word)) => {
                for k in 0..parts {
                    // SAFETY: as below; the root signature has the word.
                    unsafe {
                        list.list.SetComputeRoot32BitConstant(param, k * MOST_GROUPS, word);
                        list.list.ExecuteIndirect(&signature, 1, &bounded, at + u64::from(k * stride), None, 0);
                    }
                }
                // SAFETY: as above; back to no groups before.
                unsafe { list.list.SetComputeRoot32BitConstant(param, 0, word) };
                if let Some(g) = self.given[1].get_mut(param as usize) {
                    *g = GivenRoot::None;
                }
                WIDE_GROUPS[5].fetch_add(1, Ordering::Relaxed);
            }
            None => unsafe {
                list.list.ExecuteIndirect(
                    &signature,
                    max,
                    &bounded,
                    at,
                    counter.as_ref().map(|(s, _)| &s.buffer),
                    counter.as_ref().map_or(0, |(s, at)| s.offset(*at)),
                )
            },
        }
        #[cfg(feature = "diagnostics")]
        list.pass_end();
        #[cfg(feature = "diagnostics")]
        split.part(5);
        #[cfg(feature = "diagnostics")]
        if kind == DISPATCH {
            self.walked(list, p);
        }
        if kind == MESH {
            self.mesh_scissor(list, false);
        }
        if kind == DISPATCH {
            self.buffers_written();
            // The ray-miss hold and opaque resolve also follow indirect dispatches.
            if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
                && matches!(
                    role,
                    crate::ambient::Role::Reflect | crate::ambient::Role::Reflections
                )
                && crate::ambient::on()
                && self.ambient(list, p, role)
            {
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
            }
        } else {
            self.drew(Some(p));
        }
        // The scratch buffer stays readable as arguments: the next draw of
        // the window reads it with no barrier, and the next clamp moves it
        // back (`crate::indirect`).
        if kind == DISPATCH {
            DISPATCHED.fetch_add(1, Ordering::Relaxed);
            // (KLBF_NIGHT_LIGHTS) The stand-in after indirect
            // dispatches too, as after direct ones.
            // (KLBF_EYES_FIX) And for the reflections' `CS_RayMiss`, which runs as one.
            if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
                && match role {
                    crate::ambient::Role::Reflections => false,
                    crate::ambient::Role::Radiance | crate::ambient::Role::Resolve => {
                        crate::ambient::night_lights()
                            || crate::ambient::local()
                            || crate::ambient::reflect_level() > 0.0
                    }
                    _ => {
                        crate::ambient::night_lights()
                            || matches!(
                                role,
                                crate::ambient::Role::Reflect | crate::ambient::Role::WaterResolve
                            )
                    }
                }
                && crate::ambient::on()
                && self.ambient(list, p, role)
            {
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
            }
        } else {
            DRAWN.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        split.part(6);
        true
    }
}

/// (Fox T, `VICTORY_PASS_TIMES`) A step of the layer's before a draw or
/// dispatch, timed as a pass of kind `layer-step`.
#[cfg(feature = "diagnostics")]
struct LayerStep<'a>(Option<&'a HostList>);

#[cfg(feature = "diagnostics")]
impl<'a> LayerStep<'a> {
    fn begin(list: &'a HostList, name: &'static str) -> Self {
        Self::named(list, || std::sync::Arc::from(name))
    }

    fn named(list: &'a HostList, name: impl FnOnce() -> std::sync::Arc<str>) -> Self {
        if !crate::host::passtimes::steps() {
            return LayerStep(None);
        }
        list.pass_begin(crate::host::passtimes::Kind::Layer, name);
        LayerStep(Some(list))
    }
}

/// (Fox T, diagnostics) `what` and the host texture of title resource
/// `resource`: size, format, levels, flags (render target 1, depth 2,
/// unordered access 4), for the pass times.
#[cfg(feature = "diagnostics")]
fn texture_label(what: &str, resource: usize) -> std::sync::Arc<str> {
    match crate::resource::host_resource(resource as This) {
        // SAFETY: a live resource.
        Some(t) => {
            let d = unsafe { t.GetDesc() };
            std::sync::Arc::from(format!(
                "{what} {}x{}x{} format {} levels {} flags {:#x}",
                d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.MipLevels, d.Flags.0
            ))
        }
        None => std::sync::Arc::from(format!("{what} (no host texture)")),
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for LayerStep<'_> {
    fn drop(&mut self) {
        if let Some(list) = self.0 {
            list.pass_end();
        }
    }
}

/// `DispatchX`: the counts are threads (the console's dispatch initiator bit
/// "use thread dimensions"). Taken for groups, a
/// rehydration stage of the structure builder ran up to 64 times its threads
/// and stored over the structures after its own (runs light-1 to light-9).
const THREAD_DIMENSIONS: u32 = 0x20;

/// `VICTORY_THREAD_DIMENSIONS=0`: such counts are taken for groups, as before.
fn thread_dimensions() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_THREAD_DIMENSIONS").is_none_or(|v| v != "0"))
}

/// The groups of `size` threads that hold `threads`.
fn dispatch_groups(threads: [u32; 3], size: [u32; 3]) -> [u32; 3] {
    std::array::from_fn(|i| threads[i].div_ceil(size[i]))
}

/// Where a compute pipeline's user data has a word the host computes: the
/// root parameter and the dword in it.
/// (`VICTORY_GROUPS_SPLIT_PARTS=<n>`, default 2) Parts an indirect dispatch record is clamped
/// into: up to n * 65,535 groups in X run (the title's tile lists ask for up to 115,200 at
/// 2560x1440: 8x4 tiles). Each part is an execution of its own, most of them empty.
fn groups_parts() -> u32 {
    static PARTS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *PARTS.get_or_init(|| {
        victory_core::env::var("VICTORY_GROUPS_SPLIT_PARTS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .filter(|&n: &u32| (1..=16).contains(&n))
            .unwrap_or(2)
    })
}

/// (`VICTORY_GROUPS_SPLIT=2`) Pipelines whose dispatch records were found asking for more than
/// 65,535 groups in X (by a probe's clamp, [`split_this`]): theirs are clamped in parts from
/// then on.
static WIDE_PIPES: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Called with what a list's probe found (`HostList::budget`'s notes).
pub(crate) fn learned_wide(pipeline: usize) {
    let mut wide = WIDE_PIPES.lock().unwrap_or_else(|e| e.into_inner());
    if !wide.contains(&pipeline) {
        wide.push(pipeline);
        tracing::info!(pipeline = format_args!("{pipeline:#x}"), known = wide.len(), "a pipeline's dispatch asks for more than 65,535 groups: clamped in parts from now on (VICTORY_GROUPS_SPLIT=2)");
    }
}

/// (`VICTORY_GROUPS_SPLIT=2`) Whether the dispatch record of `pipeline` is clamped in parts in
/// `list`: a pipeline found asking for more, or a probe (at most one a recording, four a frame,
/// and a pipeline at most every 64 frames), which the clamp tells about (`learned_wide`).
fn split_this(list: &HostList, pipeline: usize) -> bool {
    if WIDE_PIPES.lock().unwrap_or_else(|e| e.into_inner()).contains(&pipeline) {
        return true;
    }
    if list.probe.load(Ordering::Relaxed) != 0 {
        return false;
    }
    static PROBED: std::sync::Mutex<Option<(u64, u32, std::collections::HashMap<usize, u64>)>> = std::sync::Mutex::new(None);
    let frame = crate::frame::current();
    let mut probed = PROBED.lock().unwrap_or_else(|e| e.into_inner());
    let (at, n, last) = probed.get_or_insert_with(|| (frame, 0, std::collections::HashMap::new()));
    if *at != frame {
        (*at, *n) = (frame, 0);
    }
    if *n >= 4 || last.get(&pipeline).is_some_and(|&f| frame < f + 64) {
        return false;
    }
    *n += 1;
    last.insert(pipeline, frame);
    // (the recording's budget words first: their notes take the probe of the run before)
    if list.budget().is_none() {
        return false;
    }
    list.probe.store(pipeline, Ordering::Relaxed);
    true
}

/// D3D12's most thread groups of a dispatch in a dimension
/// (`D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION`).
const MOST_GROUPS: u32 = 65_535;

/// Dispatches asking for more than [`MOST_GROUPS`] in a dimension since the last line: direct
/// ones, the most a direct one asked, indirect records (counted by the clamp on the card), the
/// most an indirect record asked; parts run by `VICTORY_GROUPS_SPLIT` (direct dispatches and
/// indirect executions); indirect executions run in parts.
pub(crate) static WIDE_GROUPS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Programs whose direct dispatches asked for more than [`MOST_GROUPS`], with the most asked.
static WIDE_NAMES: std::sync::Mutex<Vec<(String, u32)>> = std::sync::Mutex::new(Vec::new());

/// Notes a dispatch of `name` that asks for `most` groups in a dimension.
fn note_wide(name: &str, most: u32, _indirect: bool) {
    WIDE_GROUPS[0].fetch_add(1, Ordering::Relaxed);
    WIDE_GROUPS[1].fetch_max(u64::from(most), Ordering::Relaxed);
    let mut names = WIDE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = names.iter_mut().find(|n| n.0 == name) {
        n.1 = n.1.max(most);
    } else if names.len() < 32 {
        names.push((name.to_owned(), most));
    }
}

/// The line of [`WIDE_GROUPS`], with the frame line: what asked for more than D3D12 runs in a
/// dimension, and what `VICTORY_GROUPS_SPLIT` did with it.
pub(crate) fn wide_groups_line(frames: f64) {
    let v: [u64; 6] = std::array::from_fn(|k| {
        WIDE_GROUPS[k].swap(0, Ordering::Relaxed)
    });
    if v.iter().all(|&n| n == 0) {
        return;
    }
    let names: Vec<String> = WIDE_NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(n, most)| format!("{n} ({most})"))
        .collect();
    tracing::info!(
        "dispatches over 65,535 groups in a dimension, per frame: direct {:.2} (the most {}), indirect records {:.2} (the most {}); \
         run in parts (VICTORY_GROUPS_SPLIT={}): {:.2} direct parts, {:.2} indirect executions in parts; direct ones by program since the start: [{}]{}",
        v[0] as f64 / frames,
        v[1],
        v[2] as f64 / frames,
        v[3],
        if victory_shader::emit::groups_split() { "1" } else { "0: cut by the clamp or by the driver" },
        v[4] as f64 / frames,
        v[5] as f64 / frames,
        names.join(", "),
        if victory_shader::emit::groups_split() { "" } else { "; without the switch an indirect record is clamped to 65,535 (the last groups, the lowest tiles, are not run)" }
    );
}

fn compute_word(p: &HostPipeline, kind: u32) -> Option<(u32, u32)> {
    let stage = p.stages.first().filter(|_| p.compute)?;
    let (param, _) = stage.user_data?;
    let word = stage.translated().host.user_data.iter().find(|u| u.root == RootType::Other(kind))?;
    Some((param, word.index))
}

#[cfg(test)]
mod thread_tests {
    use super::*;

    #[test]
    fn threads_are_counted_in_the_programs_groups() {
        assert_eq!(dispatch_groups([8847, 1, 1], [64, 1, 1]), [139, 1, 1]);
        assert_eq!(dispatch_groups([74, 1, 1], [64, 1, 1]), [2, 1, 1]);
        assert_eq!(dispatch_groups([32, 1, 1], [32, 1, 1]), [1, 1, 1]);
        assert_eq!(dispatch_groups([0, 12, 9], [64, 4, 4]), [0, 3, 3]);
    }
}

/// The host command signature for one argument of `kind` with records
/// `stride` bytes apart (no root arguments, so no root signature), made
/// once.
fn host_signature(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    // (Coder W, `VICTORY_SIGNATURE_LOCAL=1`, default off) Each recording thread keeps the
    // signatures it was given: the same objects as the shared list's, no lock shared by the
    // recorders on every indirect call.
    static LOCAL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *LOCAL.get_or_init(|| victory_core::env::var_os("VICTORY_SIGNATURE_LOCAL").is_some_and(|v| v == "1")) {
        thread_local! {
            static MINE: std::cell::RefCell<Vec<((u32, u32), ID3D12CommandSignature)>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        if let Some(s) = MINE.with_borrow(|m| m.iter().find(|(k, _)| *k == (kind, stride)).map(|(_, s)| s.clone())) {
            return Some(s);
        }
        let s = host_signature_shared(kind, stride)?;
        MINE.with_borrow_mut(|m| m.push(((kind, stride), s.clone())));
        return Some(s);
    }
    host_signature_shared(kind, stride)
}

/// [`host_signature`] through the list all threads share.
fn host_signature_shared(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    static MADE: std::sync::Mutex<Vec<((u32, u32), ID3D12CommandSignature)>> =
        std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, s)) = made.iter().find(|(k, _)| *k == (kind, stride)) {
        return Some(s.clone());
    }
    let argument = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE(kind as i32),
        ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: stride,
        NumArgumentDescs: 1,
        pArgumentDescs: &argument,
        NodeMask: 0,
    };
    let mut signature: Option<ID3D12CommandSignature> = None;
    // SAFETY: a description of one argument; no root arguments.
    let result = unsafe {
        crate::host::host()?.device.CreateCommandSignature(
            &desc,
            None::<&ID3D12RootSignature>,
            &mut signature,
        )
    };
    if let Err(e) = result {
        once!(error = %e, kind, stride, "host command signature refused");
        return None;
    }
    let signature = signature?;
    made.push(((kind, stride), signature.clone()));
    Some(signature)
}

/// Gets what a shader reads or writes through a view ready: buffer data
/// copied, textures moved to the state they need.
pub(crate) fn view_kind(view: &View) -> Option<ResourceType> {
    match view {
        View::Shader(..) | View::Placed(false, ..) => Some(ResourceType::Srv),
        View::Unordered(..) | View::Placed(true, ..) => Some(ResourceType::Uav),
        _ => None,
    }
}

thread_local! {
    /// While a stage's tables are made: the table places it moves 16-bit
    /// halves through (`HostShader::half_views`).
    static HALF_PLACES: std::cell::RefCell<Vec<(u8, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Since the start: host slots of tables made with the unsigned twin of a
/// 16-bit float or signed buffer view (`descriptor::host::half_view`).
pub(crate) static HALF_VIEWS_SHOWN: AtomicU64 = AtomicU64::new(0);

/// Logs, once per shader (at most 256), that a stage moves 16-bit halves as
/// unsigned integers through table places: the face programs (`compute_graph_ops`,
/// `ped_standard_head_cs`, `ped_skinning_cs`) should show here.
fn note_half_views(pipeline: &str, shader: &str, places: &[(u8, u32)]) {
    static SEEN: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Default::default);
    if seen.len() >= 256 || !seen.insert(shader.to_owned()) {
        return;
    }
    tracing::info!(
        pipeline,
        shader,
        places = ?places,
        "a shader moves 16-bit halves as unsigned integers through these table places (root parameter, dword):          16-bit float views there are shown as their unsigned twin (VICTORY_HALF_VIEWS=0: off, needs a re-warmed shader cache)"
    );
}

/// The format of a host view of `texture` whose description names
/// `described` (none without a description): that one, or the texture's own, which is what
/// the host gives a view without a format.
fn bound_format(texture: &ID3D12Resource, described: Option<DXGI_FORMAT>) -> u32 {
    match described {
        Some(format) if format.0 != 0 => format.0 as u32,
        // SAFETY: a live texture.
        _ => unsafe { texture.GetDesc() }.Format.0 as u32,
    }
}

/// The host state a depth view needs of its texture: the read state if the
/// view writes no plane the format has (the title's read-only flags), else
/// the write state.
/// shortcut: whole textures have one state, so a view that writes one of
/// two planes counts as writing.
fn depth_state(texture: &ID3D12Resource, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>) -> u32 {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let Some(desc) = desc else {
        return DEPTH_WRITE;
    };
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut needed = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        needed |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    if desc.Flags.0 & needed == needed {
        DEPTH_READ
    } else {
        DEPTH_WRITE
    }
}

/// A few things, up to `N` of them without memory of the heap: what a draw's
/// tables are gone through with, some six lists a stage.
pub(crate) struct Few<T, const N: usize> {
    few: [T; N],
    len: usize,
    /// All of them, if they are more.
    many: Vec<T>,
}

impl<T: Copy + Default, const N: usize> Default for Few<T, N> {
    fn default() -> Self {
        Few { few: [T::default(); N], len: 0, many: Vec::new() }
    }
}

impl<T: Copy, const N: usize> Few<T, N> {
    fn push(&mut self, what: T) {
        if self.many.is_empty() && self.len < N {
            self.few[self.len] = what;
            self.len += 1;
        } else {
            if self.many.is_empty() {
                self.many.extend_from_slice(&self.few);
            }
            self.many.push(what);
        }
    }
}

impl<T, const N: usize> std::ops::Deref for Few<T, N> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        if self.many.is_empty() { &self.few[..self.len] } else { &self.many }
    }
}

impl<T, const N: usize> std::ops::DerefMut for Few<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.many.is_empty() { &mut self.few[..self.len] } else { &mut self.many }
    }
}

const BIND_CACHE_SIZE: usize = 16;
const BIND_CACHE_SLOTS: u32 = 64;
static BIND_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static BIND_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn bind_cache_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("VICTORY_BIND_CACHE").is_some_and(|v| v == "1"))
}

pub(crate) fn bind_cache_line() {
    if bind_cache_on() {
        let hits = BIND_CACHE_HITS.swap(0, Ordering::Relaxed);
        let misses = BIND_CACHE_MISSES.swap(0, Ordering::Relaxed);
        tracing::info!("bind table cache (VICTORY_BIND_CACHE=1): {hits} hits, {misses} misses");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BindTableStamp {
    heap: u64,
    title_writes: u64,
    views: u64,
}

impl BindTableStamp {
    fn new(list: &HostList, heap: u64) -> Self {
        Self {
            heap,
            title_writes: list.title_writes(),
            views: crate::descriptor::bind_table_generation(),
        }
    }
}

/// A complete, immutable dynamic table owned by this part of the recording.
struct CachedBindTable {
    stamp: BindTableStamp,
    records: Box<[[u32; 3]]>,
    first: u32,
    textures: u64,
}

impl CachedBindTable {
    fn matches(&self, stamp: BindTableStamp, records: impl Iterator<Item = [u32; 3]>) -> bool {
        self.stamp == stamp && self.records.iter().copied().eq(records)
    }
}

fn bind_table_record(table: u64, k: u32) -> [u32; 3] {
    // SAFETY: State::tables checks the full span lies in the title heap.
    unsafe { ((table + u64::from(k) * 32) as *const [u32; 3]).read_unaligned() }
}

/// Check that all slots were made and their backing is stable while the
/// dynamic slots are held. A full, non-tiled texture copy cannot grow, and
/// its slot's resource hold prevents idle eviction.
fn bind_table_textures(
    host: &crate::descriptor::host::HostHeap,
    table: u64,
    first: u32,
    records: &[[u32; 3]],
) -> Option<u64> {
    let mut textures = 0;
    for (k, &record) in records.iter().enumerate() {
        let k = k as u32;
        if bind_table_record(table, k) != record {
            return None;
        }
        if !crate::descriptor::is_view_record(record) {
            continue;
        }
        let handle = table + u64::from(k) * 32;
        let view = crate::descriptor::view(handle)?;
        let kept = host.slot_resource_id(first + k)?;
        let resource = match view {
            View::Constant(..) => continue,
            View::Shader(resource, _) => resource as This,
            View::Placed(false, resource, desc) if resource[0] != 1 => {
                let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                crate::resource::placed_known(address, &resource)?
            }
            _ => return None,
        };
        let copy = crate::resource::made_copy(resource)?;
        if copy.base != 0 || copy.tiled.is_some() || copy.texture.as_raw() as usize != kept {
            return None;
        }
        textures |= 1 << k;
    }
    Some(textures)
}

#[cfg(test)]
mod bind_cache_tests {
    use super::*;

    fn table() -> CachedBindTable {
        CachedBindTable {
            stamp: BindTableStamp {
                heap: 7,
                title_writes: 2,
                views: 11,
            },
            records: Box::new([[1, 2, 3], [4, 5, 6]]),
            first: 20,
            textures: 0,
        }
    }

    #[test]
    fn bind_cache_compares_exact_ordered_records_from_another_address() {
        let cached = table();
        let mut source = [[1, 2, 3, 0, 0, 0, 0, 0], [4, 5, 6, 0, 0, 0, 0, 0]];
        let records = |source: &[[u32; 8]; 2]| {
            let table = source.as_ptr() as u64;
            (0..2).map(move |k| bind_table_record(table, k))
        };
        assert!(cached.matches(cached.stamp, records(&source)));
        assert!(!cached.matches(cached.stamp, records(&source).rev()));
        assert!(!cached.matches(cached.stamp, records(&source).take(1)));
        source[0][2] = 4;
        assert!(!cached.matches(cached.stamp, records(&source)));
    }

    #[test]
    fn bind_cache_rejects_heap_changes_view_frees_and_intervening_title_writes() {
        let cached = table();
        let stamp = cached.stamp;
        let records = || cached.records.iter().copied();
        assert!(!cached.matches(BindTableStamp { heap: 8, ..stamp }, records()));
        assert!(!cached.matches(BindTableStamp { views: 12, ..stamp }, records()));
        assert!(!cached.matches(
            BindTableStamp {
                title_writes: 3,
                ..stamp
            },
            records()
        ));
    }

    #[test]
    fn bind_cache_is_discarded_when_dynamic_tables_are_released() {
        let mut state = State::default();
        state.bind_tables = Some(Box::new(std::array::from_fn(|i| (i == 0).then(table))));
        state.tables_done();
        assert!(state.bind_tables.is_none());
    }
}

/// A table made afresh in dynamic slots, in a list ([`State::tables`]).
struct FreshTable {
    first: u32,
    /// The part of the title's list it was made in ([`State::part`]).
    part: u32,
    /// (Fox T, `VICTORY_TABLE_NAMED_ONLY`) Its slots made, one bit each
    /// (verify: those named-only would have made); `None`: all.
    built: Option<Vec<u64>>,
    /// The list's epoch ([`HostList::epoch`]) at which all its entries that
    /// these readers (a stage's list of what it reads, whether it stores, the
    /// tested depth target) read were brought up to date, and whether that read the
    /// tested depth target.
    epoch: u64,
    ready: Vec<((usize, usize, bool, usize), bool)>,
}

/// Whether a table a list reads again, with nothing changed in the list
/// since, is left as it is (`VICTORY_READY_ONCE=0`: every entry is gone
/// through again at every draw).
fn ready_once() -> bool {
    crate::toggled!("VICTORY_READY_ONCE")
}

/// A hash of records' words: 64 bits, two multiplications a record. (The
/// standard library's took 3 % of the recording threads' time.)
#[derive(Default)]
struct RecordHash(u64);

impl RecordHash {
    fn add(&mut self, [a, b, c]: [u32; 3]) {
        let fold = |x: u64, y: u64| {
            let p = u128::from(x) * u128::from(y);
            p as u64 ^ (p >> 64) as u64
        };
        let words = u64::from(a) << 32 | u64::from(b);
        let first = fold(self.0 ^ words ^ 0x2d35_8dcc_aa6c_78a5, 0x8bb8_4b93_962e_acc9 ^ u64::from(c));
        self.0 = fold(first ^ 0x4b33_a62e_d433_d4a3, 0x4d5a_2da5_1de1_aa47 ^ self.0.rotate_left(23)) ^ first;
    }
}

/// `record`: the title descriptor the view is in (0: not known), for the
/// texture detail meter (`VICTORY_TEXTURE_DETAIL`).
fn readable(list: &HostList, kind: ResourceType, view: &View, record: u64) {
    const UNORDERED_ACCESS: u32 = 0x8;
    let placed = crate::descriptor::host::placed_texture(view);
    // (F11) The texture views draws bind, meter only.
    #[cfg(feature = "diagnostics")]
    if kind == ResourceType::Srv {
        crate::texdetail::bound(view, placed.as_ref(), record);
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = record;
    let view = placed.as_ref().unwrap_or(view);
    // Buffer views read title memory: their range is copied at submission;
    // what shaders write through unordered access goes back to it after.
    if let Some((shadow, address, len)) = crate::descriptor::host::buffer_copy(view) {
        #[cfg(feature = "diagnostics")]
        let step = LayerStep::begin(list, "tables: a buffer view's range refreshed");
        #[cfg(feature = "diagnostics")]
        crate::host::refresh_kind(7);
        shadow.refresh(list, address, len);
        #[cfg(feature = "diagnostics")]
        drop(step);
        if kind == ResourceType::Uav {
            // A shader that cannot store to buffers leaves the range as
            // the title has it: nothing to find afterwards.
            if STORES.get() || !write_skip() {
                #[cfg(feature = "diagnostics")]
                crate::host::wide_write(address, len, 0);
                shadow.gpu_writes(list, address, len);
            } else {
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOut, 1);
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOutBytes, len);
                }
            }
        }
    }
    match (view, kind) {
        (View::Shader(resource, _), ResourceType::Srv) => {
            // A view the title placed, in another format, in the memory of
            // a texture the host writes: that texture's texels, copied on
            // the host (title memory does not have them).
            #[cfg(feature = "diagnostics")]
            let step = LayerStep::named(list, || texture_label("tables: alias copy into", *resource));
            let aliased = crate::resource::alias_of(*resource as This)
                .is_some_and(|source| crate::texture::alias(list, *resource as This, source));
            #[cfg(feature = "diagnostics")]
            drop(step);
            if !aliased
                && let Some(t) = crate::resource::host_copy(*resource as This)
                && t.flags() & 0x7 == 0
            {
                // (A texture the title writes: no target, depth or unordered
                // access, `crate::texture::title_written`.)
                // Of a texture the title placed, the levels the view shows.
                let first = match (&placed, view) {
                    (Some(_), View::Shader(_, Some(desc))) => crate::resource::first_mip(desc),
                    _ => 0,
                };
                #[cfg(feature = "diagnostics")]
                let step = LayerStep::named(list, || texture_label("tables: upload of", *resource));
                crate::texture::upload_from(list, *resource as This, first);
                #[cfg(feature = "diagnostics")]
                drop(step);
            }
            // A depth texture shaders also write: what they wrote, first.
            #[cfg(feature = "diagnostics")]
            let step = LayerStep::named(list, || texture_label("tables: depth twin before a read of", *resource));
            list.twin_use(*resource as This, false, false);
            #[cfg(feature = "diagnostics")]
            drop(step);
            // The depth target the draw only tests is read in both ways at
            // once: both read states, which its preparation asks for too.
            let (tested, _) = TESTED_DEPTH.get();
            let state = if tested != 0 && tested == *resource {
                TESTED_DEPTH.set((tested, true));
                DEPTH_READ | SHADER_RESOURCE
            } else {
                SHADER_RESOURCE
            };
            #[cfg(feature = "diagnostics")]
            let step = LayerStep::named(list, || texture_label("tables: to the read state:", *resource));
            crate::list::ensure_state(list, *resource as This, state);
            #[cfg(feature = "diagnostics")]
            drop(step);
            #[cfg(feature = "diagnostics")]
            if tracing::enabled!(tracing::Level::DEBUG)
                && let Some(t) = crate::resource::host_resource(*resource as This)
            {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                if d.Flags.0 & 7 == 0 {
                    tracing::debug!(
                        resource = format_args!("{resource:#x}"),
                        ?d,
                        "a shader reads a texture the title fills"
                    );
                }
            }
        }
        (View::Unordered(resource, _, _), ResourceType::Uav) => {
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(*resource as This);
            // Some compute-written textures are also read by the title CPU.
            list.texture_written(*resource as This);
            // Unordered access to a depth texture is its colour twin's.
            #[cfg(feature = "diagnostics")]
            let step = LayerStep::named(list, || texture_label("tables: to unordered access (or its depth twin):", *resource));
            if !list.twin_use(*resource as This, true, true) {
                crate::list::ensure_state(list, *resource as This, UNORDERED_ACCESS);
            }
            #[cfg(feature = "diagnostics")]
            drop(step);
        }
        _ => {}
    }
}

/// The pixel shaders whose draws get their slots listed
/// ([`State::slots_text`]): `VICTORY_LIST_SLOTS`, hash prefixes separated
/// by commas. None by default.
#[cfg(feature = "diagnostics")]
fn list_slots() -> &'static [String] {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        victory_core::env::var("VICTORY_LIST_SLOTS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

/// A fingerprint of the 4 KiB of title memory at `at` (FNV-1a, 64 bits; of
/// 4 KiB of zeros it is always the same value, which `slots.py` knows), or
/// "unreadable".
#[cfg(feature = "diagnostics")]
fn print_4k(at: u64) -> String {
    let mut bytes = [0u8; 4096];
    if at == 0 || !crate::host::read_into(at as *const u8, &mut bytes) {
        return "unreadable".into();
    }
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for b in bytes {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The `bytes` of title memory at `at`: how many are mapped, and the
/// fingerprints of the first and the last 4 KiB (a texture's smallest
/// levels lie first, its largest last).
#[cfg(feature = "diagnostics")]
fn memory_state(at: u64, bytes: u64) -> String {
    let mapped = crate::texture::mapped_bytes(at as *const u8, bytes as usize);
    let last = at + bytes.saturating_sub(4096);
    format!("memory={at:#x} mapped={mapped}/{bytes} first4k={} last4k={}", print_4k(at), print_4k(last))
}

/// Title texture `this` for the frame listing: its size, whether it has a
/// host copy (not made here), its staging buffer's state, whether the host
/// copied into it, and its memory ([`memory_state`]).
#[cfg(feature = "diagnostics")]
fn texture_state(this: This) -> String {
    let Some((at, desc)) = crate::resource::texture_memory(this) else {
        return "not a texture".into();
    };
    // SAFETY: 56 bytes in the description's layout.
    let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
    let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
    let staged = match crate::texture::staged_state(this) {
        Some((uploaded, dirty)) => format!("staged=yes uploaded={uploaded} dirty={dirty}"),
        None => "staged=no".into(),
    };
    format!(
        "{}x{} f{} levels={} host_copy={} {staged} host_written={} title_fills={} {}",
        u64::from(words[4]) | u64::from(words[5]) << 32,
        words[6],
        words[8],
        words[7] >> 16,
        crate::resource::host_made(this).is_some(),
        crate::texture::host_wrote(this as usize),
        crate::resource::title_fills(this),
        memory_state(at as u64, bytes)
    )
}

/// A view of the title's heap for the frame listing: a texture with its
/// state ([`texture_state`]; a placed one that has no resource yet with
/// its memory alone), anything else in a few words.
#[cfg(feature = "diagnostics")]
fn view_state(view: Option<&View>) -> String {
    match view {
        None => "no view".into(),
        Some(View::Placed(false, r, d)) if r[0] != 1 => {
            let address = u64::from(d[10]) | u64::from(d[11]) << 32;
            let state = match crate::resource::texture_at_made(address, r) {
                Some(this) => texture_state(this),
                None => format!(
                    "{}x{} f{} levels={} resource=none {}",
                    u64::from(r[4]) | u64::from(r[5]) << 32,
                    r[6],
                    r[8],
                    r[7] >> 16,
                    memory_state(address, crate::resource::placed_bytes(r).unwrap_or(0))
                ),
            };
            // (Last, so that readers of the older lines still find
            // theirs: the level the view starts at, and how many it shows.)
            format!("placed texture view_format={} {state} view_levels={}+{}", d[0], d[4], d[5] as i32)
        }
        Some(View::Shader(r, d)) if crate::resource::texture_memory(*r as This).is_some() => {
            format!(
                "texture object {r:#x} view_format={} {} view_levels={}",
                d.as_ref().map_or(0, |d| d[0]),
                texture_state(*r as This),
                d.as_ref().map_or("all".to_owned(), |d| format!("{}+{}", d[4], d[5] as i32))
            )
        }
        Some(v) => format!("{v:?}").chars().take(80).collect(),
    }
}

/// A view in a few words (diagnostics builds).
#[cfg(feature = "diagnostics")]
fn describe(view: Option<&View>) -> String {
    let texture = |r: This| {
        crate::resource::host_made(r).map(|t| {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{} flags {:#x} of {r:?}", d.Width, d.Height, d.Format.0, d.Flags.0)
        })
    };
    match view {
        None => "no view".into(),
        Some(v @ View::Shader(r, _)) => texture(*r as This)
            .unwrap_or_else(|| format!("buffer {:?}", crate::descriptor::host::buffer_range(v))),
        Some(v @ View::Unordered(r, ..)) => match texture(*r as This) {
            Some(t) => format!("uav texture {t}"),
            None => format!(
                "uav resource {r:#x} buffer {:?}",
                crate::descriptor::host::buffer_range(v)
            ),
        },
        Some(View::Placed(u, r, d)) => format!(
            "placed uav={u} dim {} {}x{} f{} layout {:#x} at {:#x}",
            r[0],
            u64::from(r[4]) | u64::from(r[5]) << 32,
            r[6],
            r[8],
            r[11],
            u64::from(d[10]) | u64::from(d[11]) << 32
        ),
        // The first four values, as a colour rectangle's constants are.
        Some(View::Constant(address, size))
            if *size >= 16 && crate::texture::committed(*address as *const u8, 16) =>
        {
            // SAFETY: 16 committed bytes of title memory.
            let v = unsafe { (*address as *const [f32; 4]).read_unaligned() };
            format!("Constant({address:#x}, {size}) {v:?}")
        }
        Some(v) => format!("{v:?}").chars().take(60).collect(),
    }
}

/// The console's own primitive topologies.
const TRIANGLE_FAN: u32 = 6;
const RECTANGLES: u32 = 17;
const LINE_LOOP: u32 = 18;
const QUADS: u32 = 19;
const QUAD_STRIP: u32 = 20;

/// Fixed-function state, straight onto the host list.
pub(crate) fn viewports(list: &HostList, viewports: &[D3D12_VIEWPORT]) {
    // SAFETY: an open list.
    unsafe { list.list.RSSetViewports(viewports) };
}

pub(crate) fn scissors(list: &HostList, rects: &[RECT]) {
    // SAFETY: an open list.
    unsafe { list.list.RSSetScissorRects(rects) };
}

pub(crate) fn blend_factor(list: &HostList, factor: Option<&[f32; 4]>) {
    // SAFETY: an open list.
    unsafe { list.list.OMSetBlendFactor(factor) };
}

pub(crate) fn stencil_ref(list: &HostList, reference: u32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || format!("STENCIL REF {reference:#x}"));
    // SAFETY: an open list.
    unsafe { list.list.OMSetStencilRef(reference) };
}

pub(crate) fn depth_bounds(list: &HostList, min: f32, max: f32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        format!("DEPTH BOUNDS {min}..{max}")
    });
    if crate::host::host().is_some_and(|h| h.depth_bounds())
        && let Ok(l1) = list.list.cast::<ID3D12GraphicsCommandList1>()
    {
        // SAFETY: an open list on a device that supports depth bounds.
        unsafe { l1.OMSetDepthBounds(min, max) };
    }
}

/// Per-frame texture staging byte budget scaled from the adapter's local VRAM
/// budget (`None` keeps the 192 MiB 12 GiB baseline).
fn staging_budget_per_frame(vram_budget: Option<u64>) -> u64 {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    match vram_budget {
        Some(budget) if budget <= 6 * GIB => 96 * MIB,
        Some(budget) if budget >= 20 * GIB => 384 * MIB,
        Some(budget) if budget > 12 * GIB => 256 * MIB,
        _ => 192 * MIB,
    }
}

#[cfg(test)]
mod tests {
    use super::staging_budget_per_frame;

    /// (`VICTORY_FULL_LET_GO_MS`) Without the switch every full pass lets
    /// idle copies go; with it, the first pass does, then none until the
    /// gap has passed, and of two passes asking at once only one.
    #[test]
    fn a_full_card_lets_go_at_most_once_a_gap() {
        use super::full_let_go_due_with as due;
        use std::sync::atomic::AtomicU64;
        let last = AtomicU64::new(0);
        assert!((0..5).all(|i| due(&last, 0, 1000 + i)));
        let last = AtomicU64::new(0);
        assert!(due(&last, 500, 1000));
        assert!(!due(&last, 500, 1001));
        assert!(!due(&last, 500, 1499));
        assert!(due(&last, 500, 1500));
        assert!(!due(&last, 500, 1500));
        assert!(!due(&last, 500, 1999));
        assert!(due(&last, 500, 2600));
        // A clock at 0 still counts as a first look.
        let last = AtomicU64::new(0);
        assert!(due(&last, 500, 0));
        assert!(!due(&last, 500, 1));
    }

    #[test]
    fn staging_budget_scales_with_vram_budget() {
        const GIB: u64 = 1 << 30;
        const MIB: u64 = 1 << 20;
        assert_eq!(staging_budget_per_frame(None), 192 * MIB);
        assert_eq!(staging_budget_per_frame(Some(4 * GIB)), 96 * MIB);
        assert_eq!(staging_budget_per_frame(Some(6 * GIB)), 96 * MIB);
        assert_eq!(staging_budget_per_frame(Some(8 * GIB)), 192 * MIB);
        assert_eq!(staging_budget_per_frame(Some(12 * GIB)), 192 * MIB);
        assert_eq!(staging_budget_per_frame(Some(13 * GIB)), 256 * MIB);
        assert_eq!(staging_budget_per_frame(Some(14 * GIB)), 256 * MIB);
        assert_eq!(staging_budget_per_frame(Some(16 * GIB)), 256 * MIB);
        assert_eq!(staging_budget_per_frame(Some(20 * GIB)), 384 * MIB);
        assert_eq!(staging_budget_per_frame(Some(24 * GIB)), 384 * MIB);
        assert_eq!(staging_budget_per_frame(Some(32 * GIB)), 384 * MIB);
    }

    /// (Fox T, `VICTORY_TABLE_NAMED_ONLY`) A table's named slots: what the code reads
    /// and what the used-resource list names; any when read at a computed place.
    #[test]
    fn named_slots_join_code_reads_and_the_used_list() {
        use victory_shader::{ResourceType, RootType, UsedResource};
        let used = |slot, at| UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: at,
            lower_bound: 0,
            stride: 0,
            dwords: 8,
            user_data: 0,
            slot,
        };
        let plan = super::TablePlan::new(&[used(1, 0), used(1, 24), used(2, 0)], &[], Some(&[(1, 5), (1, 3), (2, u32::MAX)]));
        assert_eq!(plan.groups[0].named.as_deref(), Some([0, 3, 5].as_slice()));
        assert_eq!(super::named_need(&plan.groups[0], 4), Some([0, 3].as_slice()));
        assert_eq!(plan.groups[1].named, None);
        let unknown = super::TablePlan::new(&[used(1, 0)], &[], None);
        assert_eq!(unknown.groups[0].named, None);
        let mut bits = vec![0u64; 2];
        super::set_bit(&mut bits, 70);
        assert!(super::bit(&bits, 70) && !super::bit(&bits, 6));
    }
}

#[cfg(test)]
mod record_hash_tests {
    use super::{Few, RecordHash};

    #[test]
    fn a_few_things_are_kept_in_order_however_many() {
        for n in 0..10u32 {
            let mut few: Few<u32, 4> = Few::default();
            (0..n).for_each(|i| few.push(n - i));
            assert_eq!(few.to_vec(), (0..n).map(|i| n - i).collect::<Vec<_>>());
            few.sort_unstable();
            assert_eq!(few.to_vec(), (1..=n).collect::<Vec<_>>());
        }
    }

    #[test]
    fn records_that_differ_hash_apart() {
        let of = |records: &[[u32; 3]]| {
            let mut h = RecordHash::default();
            records.iter().for_each(|r| h.add(*r));
            h.0
        };
        let mut seen = std::collections::HashSet::new();
        // One record, one word or two of it different; runs of zeros; order.
        for a in 0..64u32 {
            for b in 0..64u32 {
                for c in [0, 1, 0x8000_0000, u32::MAX] {
                    assert!(seen.insert(of(&[[a, b, c]])));
                    assert!(seen.insert(of(&[[1, 2, 3], [a, b, c]])));
                    assert!(seen.insert(of(&[[a, b, c], [1, 2, 3], [0, 0, 0]])));
                }
            }
        }
        assert!(seen.insert(of(&[])));
        // (One record of zeros is among the above.)
        let zeros: Vec<u64> = (2..100).map(|n| of(&vec![[0; 3]; n])).collect();
        assert!(zeros.iter().all(|h| seen.insert(*h)));
    }
}
