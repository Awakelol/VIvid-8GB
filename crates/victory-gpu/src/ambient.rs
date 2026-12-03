//! A stand-in for the indirect light the title traces rays for.
//!
//! With the ray-tracing structure builder off (`crate::pipeline::builder_runs`)
//! the title's rays find nothing. Its program that resolves the diffuse light
//! of its screen probes (`CS_ScreenProbes_TemporalResolve_*`) then leaves the
//! sky's light outdoors, nothing indoors (walls are black where no lamp or
//! sun reaches) and, in blocks of the picture's tiles, what the probes'
//! memory held. Right after that program the light is raised to an estimate
//! and bounded by a multiple of it.
//!
//! That a stand-in can be put there, and in which of the program's images,
//! is beloooo's find (VIctory-Belobug-AMD, 06031237, 4f45ab88, cd9f78ce,
//! GPL-3.0-or-later), which puts a constant there, shaded in creases from the
//! scene's depth. The estimate here is worked out from the frame instead, so
//! it follows the hour, the room and its lamps by itself: the light the
//! visible surfaces send out (the title keeps it for its own screen traces:
//! `CS_CacheScreenSpaceRadiance`, the frame before) is averaged in 64x36
//! cells, and every point gets the mean of the cells weighted by the share of
//! its surroundings they cover, as a directional value (first-order harmonics
//! at 160x90 points, taken between them by depth).
//!
//! `VICTORY_REFLECT_STANDIN` adds a directional bound after the opaque
//! reflection resolve. `VICTORY_REFLECT_SKYLIT=1` gates the whole-view outdoor
//! exemptions using the title's diffuse light relative to its sky probe.
//! `VICTORY_AMBIENT_LOCAL=1` limits how far bright cells contribute and slows
//! rising light. It also uses the title's typical diffuse light to fill holes.
//! All three are off by default.
//!
//! What it assumes: what is not on screen sends out what is (with a slow
//! mean of the last seconds, so that turning into a dark corner is not black
//! at once). No occlusion but the creases'.
//!
//! `VICTORY_AMBIENT`:
//! - unset or `0`/`off`: the title's own output.
//! - a number: that share of the estimate (1: all of it).
//! - `constant:<level>`: the constant.
//!
//! Unset, `KLBF_AMBIENT_EST=1` has all of the estimate.
//!
//! `KLBF_NIGHT_LIGHTS=1` (off): unset, 0.8 of the estimate, the air bounded at 1.5 and the
//! title's own resolved light kept where it is above the estimate (bounded by `most` times
//! it, magenta leftovers dropped), so the light of lamps and headlights carried by the
//! frame's surfaces reaches what is around them at night. The settings and the kept
//! leftover are those of eikkapine/victory-amd (GPL-3.0), rewritten here.
//!
//! `VICTORY_AMBIENT_SHADE=<strength>,<radius in metres>` sets the creases.
//! `VICTORY_LOOK_CONTRAST=<0..1>` deepens shade below the running mean.
//! `VICTORY_LOOK_SUN=<0..1>` adds bounded fill where cached surfaces are
//! much brighter than the running mean. Both default to 0 and use the estimate.
//!
//! `VICTORY_AMBIENT_DARKS=1` reduces the fill using the title's material
//! occlusion and the last screen-radiance image. `VICTORY_AMBIENT_DARKS_K`
//! controls the reduction (default 1); at least 20% of the fill is kept.
//!

//! `VICTORY_SPECKLE_SCRUB=1` (off) repairs isolated bright or non-finite
//! estimates from their neighbours and caps the stand-in's diffuse light.
//!
//!
//! The air of a room is lit by the same probes: without rays they hold the
//! sky's light indoors too, a brown veil at sunset. `VICTORY_AMBIENT_AIR`
//! bounds what the air scatters by a multiple of the light around.
//!
//! `KLBF_EYES_FIX=1` (off): eyes that glow white in dark rooms, and glossy floors
//! that mirror a white sky indoors. Without rays every reflection ray misses and
//! the title's `CS_RayMiss` gives it the sky, so the reflections the resolves
//! after it (`CS_TemporalResolve2_Opaque`, `CS_TemporalResolve1_Alpha`) put on
//! eyes and floors indoors are those of open sky. With the switch, what each
//! `CS_RayMiss` left is held to the light around each point (the light the
//! stand-in gathers from the screen); over it, that light takes its place. The
//! water's chain runs the same program and mirrors the sky truly, so the image
//! its resolve reads is left alone. `CS_RayMiss` is dispatched indirectly: the
//! hold follows indirect dispatches. The lead is zzz's (after avatarmanz); the
//! hold at `CS_RayMiss`, its place and the water's are kyokyotosh's
//! (VIctory-6700XT a5effec, GPL-3.0), rewritten here.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host};

/// Programs of the title the stand-in follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Resolves the diffuse light.
    Resolve,
    /// Keeps the light visible surfaces send out.
    Radiance,
    /// Adds the lamps' light to what the air scatters (the last program
    /// that writes that volume before it is summed up along the view).
    Air,
    /// (`KLBF_EYES_FIX`) Gives reflection rays that missed what they reflect (the sky).
    Reflect,
    /// (`KLBF_EYES_FIX`) Resolves the water's reflections: the image it reads is noted
    /// ([`note_water`]) and left as it is.
    WaterResolve,
    /// Resolves opaque reflections, including the sky fallback.
    Reflections,
}

/// The program's part in this, by its name in the container.
pub(crate) fn role(container: &[u8]) -> Option<Role> {
    role_with_reflections(container, reflect_level() > 0.0)
}

fn role_with_reflections(container: &[u8], reflections: bool) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    if has(b"CS_ScreenProbes_TemporalResolve") {
        Some(Role::Resolve)
    } else if has(b"CS_CacheScreenSpaceRadiance") {
        Some(Role::Radiance)
    } else if has(b"CS_AccumulateLocalLightInscatteringVolume") {
        Some(Role::Air)
    } else if reflections && has(b"CS_TemporalResolve2_Opaque") {
        Some(Role::Reflections)
    } else if eyes() && has(b"CS_RayMiss_") {
        // (The screen probes' own is `CS_ScreenProbe_RayMiss_`.)
        Some(Role::Reflect)
    } else if eyes() && has(b"CS_TemporalResolve2_Water") {
        Some(Role::WaterResolve)
    } else {
        None
    }
}

/// Where the resolve writes the diffuse light (R9G9B9E5 as 32-bit integers)
/// and reads the scene's depth, and where the other writes the light of
/// visible surfaces: root parameter and place in its table, in dwords.
pub(crate) const LIGHT: (u8, u32) = (1, 176);
pub(crate) const DEPTH: (u8, u32) = (0, 464);
pub(crate) const DEPTH_PLANE: (u8, u32) = (0, 688);
pub(crate) const REFLECT_DEPTH: (u8, u32) = (0, 752);
pub(crate) const REFLECTED: [(u8, u32); 2] = [(1, 128), (1, 144)];
pub(crate) const SKY_PROBE: (u8, u32) = (0, 832);
/// Where the resolve reads the title's packed material flags and occlusion.
pub(crate) const MATERIAL: (u8, u32) = (1, 32);
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// Where the light the air scatters is.
pub(crate) const AIR: (u8, u32) = (1, 32);
/// Where `CS_RayMiss` writes the reflections (R11G11B10_FLOAT), and where the
/// water's resolve reads its own.
pub(crate) const REFLECT: (u8, u32) = (1, 104);

/// `KLBF_EYES_FIX=1` (off): see the module's notes.
pub(crate) fn eyes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("KLBF_EYES_FIX").is_some_and(|v| v == "1"))
}

/// The water's reflection images (title resources) as its resolve read them;
/// they live from frame to frame. ponytail: the last 8, a linear scan.
static WATER: Mutex<Vec<usize>> = Mutex::new(Vec::new());

pub(crate) fn note_water(resource: usize) {
    let mut water = WATER.lock().unwrap_or_else(|e| e.into_inner());
    if !water.contains(&resource) {
        if water.len() >= 8 {
            water.remove(0);
        }
        water.push(resource);
    }
}

pub(crate) fn is_water(resource: usize) -> bool {
    WATER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&resource)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Off,
    Estimate(f32),
    Constant(f32),
}

fn parse(set: &str) -> Set {
    let set = set.trim();
    let number = |t: &str| {
        t.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    match set.strip_prefix("constant:") {
        Some(level) => number(level).map_or(Set::Off, Set::Constant),
        None => number(set).map_or(Set::Off, Set::Estimate),
    }
}

fn set() -> Set {
    static SET: OnceLock<Set> = OnceLock::new();
    *SET.get_or_init(|| match victory_core::env::var("VICTORY_AMBIENT") {
        Ok(set) => parse(&set),
        Err(_) if night_lights() => Set::Estimate(0.8),
        Err(_) if est() => Set::Estimate(1.0),
        Err(_) => Set::Off,
    })
}

/// `KLBF_AMBIENT_EST=1` (off): with `VICTORY_AMBIENT` unset, all of the
/// estimate, so that shade without rays is not black.
/// The earlier calibration used a value of 1.
fn est() -> bool {
    victory_core::env::var_os("KLBF_AMBIENT_EST").is_some_and(|v| v == "1")
}

/// `KLBF_NIGHT_LIGHTS=1` (off): see the module's notes.
pub(crate) fn night_lights() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| victory_core::env::var_os("KLBF_NIGHT_LIGHTS").is_some_and(|v| v == "1"))
}

/// Whether the stand-in is on: set, and the title's rays find nothing.
pub(crate) fn on() -> bool {
    (set() != Set::Off || reflect_level() > 0.0) && !crate::pipeline::builder_runs()
}

fn reflect_parse(value: Option<&str>) -> f32 {
    match value.map(str::trim) {
        Some("on") => 1.0,
        Some(value) => value
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0),
        None => 0.0,
    }
}

pub(crate) fn reflect_level() -> f32 {
    static LEVEL: OnceLock<f32> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        reflect_parse(
            victory_core::env::var("VICTORY_REFLECT_STANDIN")
                .ok()
                .as_deref(),
        )
    })
}

fn reflect_limits() -> [f32; 2] {
    static LIMITS: OnceLock<[f32; 2]> = OnceLock::new();
    *LIMITS.get_or_init(|| {
        [
            ("VICTORY_REFLECT_STANDIN_MOST", 2.0),
            ("VICTORY_REFLECT_STANDIN_LEAST", 0.0),
        ]
        .map(|(name, default)| {
            victory_core::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(default)
        })
    })
}

fn opt_in(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

pub(crate) fn skylit() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| opt_in(victory_core::env::var_os("VICTORY_REFLECT_SKYLIT").as_deref()))
}

pub(crate) fn local() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        local_enabled(
            set(),
            victory_core::env::var_os("VICTORY_AMBIENT_LOCAL").as_deref(),
        )
    })
}

fn local_enabled(set: Set, value: Option<&std::ffi::OsStr>) -> bool {
    matches!(set, Set::Estimate(_)) && opt_in(value)
}

pub(crate) fn enabled(role: Role) -> bool {
    match role {
        Role::Reflections => reflect_level() > 0.0,
        Role::Radiance | Role::Resolve => set() != Set::Off || reflect_level() > 0.0,
        Role::Air | Role::Reflect | Role::WaterResolve => set() != Set::Off,
    }
}

/// The most the air scatters, as a multiple of the light around
/// (`VICTORY_AMBIENT_AIR=<multiple>`; unset or 0: what the title has).
fn air() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| {
        let set = victory_core::env::var("VICTORY_AMBIENT_AIR").unwrap_or_default();
        let night = if night_lights() { 1.5 } else { 0.0 };
        set.trim()
            .parse()
            .ok()
            .filter(|v: &f32| v.is_finite() && *v > 0.0)
            .unwrap_or(night)
    })
}

/// `VICTORY_AMBIENT_SATURATION=<0..1>` (0.4 by default since 2 Dec; 1: as before): how much of the estimate's colour is kept,
/// its brightness the same. Indoors without rays the screen's mean light is that of the sunlit window or
/// curtain, and the estimate tinted skin, hair and walls orange (the house, 2 Dec, against the title's own
/// rays: neutral skin, sandy hair, grey plaster). 0: grey light of the same brightness.
fn saturation() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| {
        victory_core::env::var("VICTORY_AMBIENT_SATURATION")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map_or(0.4, |v| v.clamp(0.0, 1.0))
    })
}

/// `VICTORY_AMBIENT_DIRECTION=<weight>[,<floor>]` (unset: 4,0.1 since 2 Dec; 1.2,0.2 as before): the weight of the estimate's
/// direction (the side of a face or body toward the room's light against the side away from it) and the
/// least share of the mean the away side keeps. Without rays the stand-in lit faces and bodies about evenly
/// from all sides (the house, 2 Dec, against the title's own rays, which model them with light); a larger
/// weight and a lower floor give them a lit and a shaded side.
fn direction() -> [f32; 2] {
    static SET: OnceLock<[f32; 2]> = OnceLock::new();
    *SET.get_or_init(|| {
        let mut set = [4.0f32, 0.1];
        let asked = victory_core::env::var("VICTORY_AMBIENT_DIRECTION").unwrap_or_default();
        for (to, v) in set.iter_mut().zip(asked.split(',')) {
            if let Ok(v) = v.trim().parse::<f32>()
                && v.is_finite()
            {
                *to = v;
            }
        }
        [set[0].clamp(0.0, 8.0), set[1].clamp(0.0, 1.0)]
    })
}

/// Strength and radius of the creases' shade. Strength 0 by default (2 Dec): at 1 it drew black smears
/// low on bright walls indoors (the house, runAE0 against runAE4 with 0, every shot), which the title's
/// own rays do not have; `VICTORY_AMBIENT_SHADE=1,0.6` brings it back.
fn shade() -> [f32; 2] {
    static SET: OnceLock<[f32; 2]> = OnceLock::new();
    *SET.get_or_init(|| {
        let mut shade = [0.0, 0.6];
        let set = victory_core::env::var("VICTORY_AMBIENT_SHADE").unwrap_or_default();
        for (to, v) in shade.iter_mut().zip(set.split(',')) {
            if let Ok(v) = v.trim().parse() {
                *to = v;
            }
        }
        shade
    })
}

fn speckle_scrub() -> bool {
    victory_core::env::var_os("VICTORY_SPECKLE_SCRUB").is_some_and(|v| v == "1")
}

pub(crate) fn darks() -> f32 {
    static K: OnceLock<f32> = OnceLock::new();
    *K.get_or_init(|| {
        if !victory_core::env::var_os("VICTORY_AMBIENT_DARKS").is_some_and(|v| v == "1") {
            return 0.0;
        }
        victory_core::env::var("VICTORY_AMBIENT_DARKS_K")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(1.0)
    })
}

fn look() -> [f32; 2] {
    static SET: OnceLock<[f32; 2]> = OnceLock::new();
    *SET.get_or_init(|| {
        ["VICTORY_LOOK_CONTRAST", "VICTORY_LOOK_SUN"].map(|name| {
            victory_core::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .map_or(0.0, |v| v.clamp(0.0, 1.0))
        })
    })
}

const SOURCE: &str = r#"
#if defined(LOOK_CONTRAST) || defined(LOOK_SUN)
#define CONSTANT_COUNT "18"
#elif defined(DARK_VIEWS)
#define CONSTANT_COUNT "16"
#else
#define CONSTANT_COUNT "15"
#endif
#define RS "RootConstants(num32BitConstants=" CONSTANT_COUNT ", b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2), UAV(u3), UAV(u4), DescriptorTable(SRV(t1)), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
#define BANDS 8
// Where in `stats` the title's own light is tallied, in how many octaves,
// and where its median is.
#define TALLY 64
#define BINS 32
#define TITLE_AT 192
// Where in `stats` the scale of the cells as they are now to the slow mean
// is (`mean`, `gather`).
#define SCALE_AT 200
// The title's own light against the screen's from which on it is out of
// doors, and from which on altogether (outdoors 1.40 by day, capture-3, and
// 0.40 at night, capture-1; indoors it leaves black).
#define OUT_FROM 0.1
#define OUT_TO 0.25
// Where in `stats` the light of the title's sky probe is (`sky_share`: its
// robust mean as RGB, and 1 when it was read), and the title's own light
// against it from which on that light is the sky's, and from which on
// altogether (`sky_lit`).
#define PROBE_AT 208
#define PROBE_N 256
#define LIT_FROM 0.02
#define LIT_TO 0.06
#ifdef DARK_VIEWS
#define DARK_W 480
#define DARK_H 270
#define DARK_FIRST (2 * CELLS + 1)
#endif
cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most; float air; float own;
    float saturation; float direction; float floor_;
#if defined(DARK_VIEWS) || defined(LOOK_CONTRAST) || defined(LOOK_SUN)
    float darks_k;
#endif
#if defined(LOOK_CONTRAST) || defined(LOOK_SUN)
    float contrast; float sun;
#endif
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are, and DARK_FIRST on the darks radiance.
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
RWByteAddressBuffer stats : register(u3);
RWStructuredBuffer<float4> sky : register(u4);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// The title's own light this frame: the median of what its resolve left on
// the surfaces seen (0 indoors, where it leaves black; out of doors the
// sky's light, whichever way the camera looks).
float title_light() {
    return asfloat(stats.Load(TITLE_AT));
}

// Out of doors, as a share: the title's own light is a fair part of the
// light the screen shows (the slow mean of the cells), not the black it
// leaves indoors.
float outdoors() {
    float shown = max(dot(cells[CELLS].rgb, LUMA), 1e-6);
    return smoothstep(OUT_FROM, OUT_TO, title_light() / shown);
}

// The title's own light is the sky's, as a share: a fair part of the light
// its sky probe gives (what every ray that misses returns, scaled), as out
// of doors, where its probes' rays that miss see the sky (0.46 at sunset,
// capture-2). Indoors its resolve leaves black, or only what its screen
// traces find of the room and its lamps: 0.0019 in the cutscene of
// capture-1 (D:), whose room counted as out of doors by `outdoors()` and
// kept the sky in its reflections (glowing blue eyes). 1 when the probe was
// not read (the test off, or no probe found in the resolve's table).
float sky_lit() {
    float4 sky_probe = asfloat(stats.Load4(PROBE_AT));
    if (sky_probe.w <= 0.0) return 1.0;
    return smoothstep(LIT_FROM, LIT_TO, title_light() / max(dot(sky_probe.rgb, LUMA), 1e-6));
}

// The garbage of the probes' memory on AMD: magenta.
bool garbage(float3 c) {
    return c.g < 0.5 * min(c.r, c.b) && max(c.r, c.b) > 0.02;
}

// The octave of a brightness among BINS (0: black, below 2^-16).
uint octave(float l) {
    return l < exp2(-16.0) ? 0 : uint(clamp(floor(log2(l)) + 17.0, 1.0, BINS - 1.0));
}

// The brightness below which that share of what was tallied by octaves
// is, within the octave by the share below it (the lowest is black).
float quantile(uint bins[BINS], float share) {
    uint all = 0;
    for (uint i = 0; i < BINS; i++) all += bins[i];
    float middle = float(all) * share, before = 0.0;
    for (uint j = 0; j < BINS; j++) {
        float n = float(bins[j]);
        if (n > 0.0 && before + n >= middle) {
            return j == 0 ? 0.0 : exp2(float(j) - 17.0 + saturate((middle - before) / n));
        }
        before += n;
    }
    return 0.0;
}

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

// The surface's normal at a texel, towards the eye, from the depth around;
// `c` the point seen there.
float3 normal_at(int2 p, float2 size, out float3 c) {
    c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    return n;
}

// A little noise of a texel's place, 0 to 1.
float noise_at(int2 p) {
    return frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
}

// The four points around a texel (of the 160x90) and their weights, those
// at its own depth `z` first; which four is dithered a little.
void around(int2 p, float2 size, float z, float noise, out uint q[4], out float w[4]) {
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    for (int k = 0; k < 4; k++) {
        int2 at = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float there = seen(int2((float2(at) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        w[k] = (b.x * b.y + 1e-3) / (0.02 + abs(there - z) / z);
        q[k] = uint(at.y * PX + at.x);
    }
}

float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = max(radiance[p], 0.0);
        c = any(isnan(c)) || any(isinf(c)) ? 0.0 : c;
        // Lamps and glints count, but not for everything.
        sum += c / max(1.0, dot(c, LUMA) / 20.0);
    }
    cells[at.y * CX + at.x] = float4(sum / 25.0, 1.0);
}
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void mean() {
#ifdef LOCAL
    // A few bright cells (a sign, a lamp, a lit window coming into view)
    // do not lift the light everywhere: no cell counts for more than the
    // tenth brightest of them or four times the middle one, whichever is
    // more; what it has above that it keeps for its surroundings alone
    // (`gather`), as the share above it in its fourth part.
    uint bins[BINS];
    for (uint o = 0; o < BINS; o++) bins[o] = 0;
    for (uint i = 0; i < CELLS; i++) bins[octave(dot(cells[i].rgb, LUMA))] += 1;
    float cap = max(max(quantile(bins, 0.9), 4.0 * quantile(bins, 0.5)), 1e-6);
    float3 sum = 0;
    for (uint j = 0; j < CELLS; j++) {
        float3 c = cells[j].rgb;
        float l = dot(c, LUMA);
        float k = l > cap ? cap / l : 1.0;
        cells[j] = float4(c * k, 1.0 / k);
        sum += c * k;
    }
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    float a = max(dot(now, LUMA), 1e-5), b = max(dot(was.rgb, LUMA), 1e-5);
    bool jumped = max(a / b, b / a) > 3.0;
    // Rises are followed four times slower than falls: lights coming into
    // view do not pump the scene.
    float share = a > b ? 1.0 - pow(1.0 - follow, 0.25) : follow;
    float3 slow = was.a > 0.0 ? lerp(was.rgb, now, jumped ? 1.0 : share) : now;
    cells[CELLS] = float4(slow, 1.0);
    // The cells as they are now, brighter than the slow mean, are scaled
    // down to it (`gather`): the light rises as the slow mean does, and
    // falls at once.
    stats.Store(SCALE_AT, asuint(min(1.0, max(dot(slow, LUMA), 1e-9) / a)));
#else
    float3 sum = 0;
    for (uint i = 0; i < CELLS; i++) sum += cells[i].rgb;
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, follow) : now, 1.0);
#endif
}
#ifdef DARK_VIEWS
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void keep_darkness(uint3 at : SV_DispatchThreadID) {
    if (at.x >= DARK_W || at.y >= DARK_H) return;
    uint w, h;
    radiance.GetDimensions(w, h);
    uint2 p = uint2((float2(at.xy) + 0.5) / float2(DARK_W, DARK_H) * float2(w, h));
    float3 c = max(radiance[p], 0.0);
    float y = dot(c, LUMA);
    cells[DARK_FIRST + at.y * DARK_W + at.x] = (isnan(y) || isinf(y) ? 0.0 : y).xxxx;
}
#endif
#endif

#ifdef PLACE
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), size);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
}
#endif

#ifdef GATHER
[RootSignature(RS)]
[numthreads(8, 2, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 d = c.xyz - p;
        float dd = dot(d, d);
#ifdef LOCAL
        // A cell's excess only lights its surroundings.
        float4 cell = cells[i];
        float3 L = cell.rgb * (1.0 + max(cell.a - 1.0, 0.0) * r2 / (dd + r2));
#else
        float3 L = cells[i].rgb;
#endif
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    toward /= whole;
#ifdef LOCAL
    float scale = asfloat(stats.Load(SCALE_AT));
    whole /= scale > 0.0 && scale <= 1.0 ? scale : 1.0;
#endif
    light /= whole;
    uint at0 = (at.y * PX + at.x) * 3;
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef TITLE
// The title's own light: what its resolve left, tallied by octaves of
// brightness at four places around each of the 160x90 points (not the sky,
// not the garbage), in `stats` from TALLY; then its median at TITLE_AT, with
// how many places were tallied, and the tally cleared for the next frame.
RWTexture2D<uint> light : register(u0);
[RootSignature(RS)]
[numthreads(8, 2, 1)]
void tally(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float2 cell = size / float2(PX, PY);
    for (uint k = 0; k < 4; k++) {
        int2 p = int2((float2(at.xy) + float2(k & 1, k >> 1) * 0.5 + 0.25) * cell);
        if (seen(p, size).z > 900.0) continue;
        float3 c = unpack(light[p]);
        if (garbage(c)) continue;
        uint ignored;
        stats.InterlockedAdd(TALLY + 4 * octave(dot(c, LUMA)), 1, ignored);
    }
}
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void typical() {
    uint bins[BINS];
    uint all = 0;
    for (uint i = 0; i < BINS; i++) {
        bins[i] = stats.Load(TALLY + 4 * i);
        all += bins[i];
    }
    // (Fewer than 64 places: the view is sky, or nothing is known.)
    float t = all >= 64 ? quantile(bins, 0.5) : 0.0;
    stats.Store2(TITLE_AT, uint2(asuint(t), all));
    for (uint k = 0; k < BINS; k++) stats.Store(TALLY + 4 * k, 0);
}
#endif

#ifdef AIR
RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last
// seconds showed it, and of the surface seen in this direction (towards a
// window the air outside may be as bright as the sky is).
[RootSignature(RS)]
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    float far = float(at.z) / float(d);
    float cap = air * lerp(dot(cells[CELLS].rgb, LUMA), dot(seen_there, LUMA), far);
#ifdef LOCAL
    cap = max(cap, air * title_light());
#endif
    float3 c = scattered[at];
    float has = dot(c, LUMA);
    if (has > cap) scattered[at] = c * (cap / has);
}
#endif

#ifdef REFLECT
RWTexture2D<float3> mirrored : register(u0);
// (KLBF_EYES_FIX) No brighter than the light around the point (`most` times
// it); over it, that light: a ray that left the screen indoors would have
// found the room, not the sky.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void hold_reflection(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(width, height) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 around = max(float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w), 0.0);
    float3 c = mirrored[at.xy];
    if (!(dot(c, LUMA) <= dot(around, LUMA) * most)) mirrored[at.xy] = around * most;
}
#endif

#ifdef RAISE
RWTexture2D<uint> light : register(u0);
#ifdef RAISE_DARKS
Texture2D<uint> material : register(t1);

float dark_luma(int2 p) {
    p = clamp(p, int2(0, 0), int2(DARK_W - 1, DARK_H - 1));
    return cells[DARK_FIRST + p.y * DARK_W + p.x].x;
}

float fill_share(int2 pixel, float2 size) {
    // The two material visibility bits are shared by the resolve and bent-cone pass.
    float visibility = float((material.Load(int3(pixel, 0)) >> 4) & 3u) / 3.0;
    // Approximate direct light with the previous frame's surface radiance.
    // Compare it with the screen mean so the mask follows changes in light level.
    float2 q = (float2(pixel) + 0.5) / size * float2(DARK_W, DARK_H) - 0.5;
    int2 p = int2(floor(q));
    float2 f = frac(q);
    float upper = lerp(dark_luma(p), dark_luma(p + int2(1, 0)), f.x);
    float lower = lerp(dark_luma(p + int2(0, 1)), dark_luma(p + int2(1, 1)), f.x);
    float lit = saturate(lerp(upper, lower, f.y) / max(dot(cells[CELLS].rgb, LUMA), 0.02));
    return max(0.2, 1.0 - darks_k * (1.0 - visibility * lit));
}
#endif
#ifdef LOOK_SUN
float3 cell_light(int2 q) {
    q = clamp(q, int2(0, 0), int2(CX - 1, CY - 1));
    float4 cell = cells[q.y * CX + q.x];
#ifdef LOCAL
    // Recover the cached radiance before the local mean capped the cell.
    return cell.rgb * cell.a;
#else
    return cell.rgb;
#endif
}
float surface_luma(float2 uv) {
    float2 g = uv * float2(CX, CY) - 0.5;
    int2 q = int2(floor(g));
    float2 f = frac(g);
    float3 upper = lerp(cell_light(q), cell_light(q + int2(1, 0)), f.x);
    float3 lower = lerp(cell_light(q + int2(0, 1)), cell_light(q + int2(1, 1)), f.x);
    return dot(lerp(upper, lower, f.y), LUMA);
}
#endif

float3 estimate(int2 p, out float open) {
    float2 size = float2(width, height);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is (as in beloooo's cd9f78ce).
    open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    if (constant > 0.0) return float3(1.0, 0.98, 0.94) * constant * open;
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // (VICTORY_AMBIENT_DIRECTION) How much the side facing the light gains over the side away from it,
    // and the least the away side keeps.
    float3 found = all + direction * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, floor_ * all, 2.5 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level * open;
    // (VICTORY_AMBIENT_SATURATION) Its colour toward grey, its brightness kept: the screen's mean
    // light indoors is that of the sunlit window or curtain, and tinted every room orange.
    found = lerp(dot(found, LUMA).xxx, found, saturation);
    return found;
}

void write_light(int2 p, float3 found, float open) {
    float3 original = found;
#if defined(LOOK_CONTRAST) || defined(LOOK_SUN)
    if (constant == 0.0) {
        float screen_mean = dot(cells[CELLS].rgb, LUMA);
        if (screen_mean > 1e-6) {
            float mean_y = screen_mean * level * open;
            float estimate_y = dot(original, LUMA);
#ifdef LOOK_CONTRAST
            if (mean_y > 1e-6) {
                float below = saturate(1.0 - estimate_y / mean_y);
                found *= 1.0 - 0.5 * contrast * below * below;
            }
#endif
#ifdef LOOK_SUN
            float bright = surface_luma((float2(p) + 0.5) / float2(width, height)) / screen_mean;
            float fill = sun * mean_y * smoothstep(2.0, 3.0, bright);
            // Contrast does not increase the headroom for sun fill.
            found += min(fill, max(0.0, 2.0 * mean_y - estimate_y));
#endif
        }
    }
#endif
#ifdef SPECKLE_SCRUB
    // Bound the added light before retaining any of the title's light.
    found = clamp(found, 0.0, 4.0);
    original = clamp(original, 0.0, 4.0);
#endif
    float estimate_y = dot(original, LUMA);
#ifdef RAISE_DARKS
    found *= fill_share(p, float2(width, height));
#endif
    if (constant > 0.0) {
        light[p] = pack(found);
        return;
    }
    // Willy/Neptune-VE leftover=off: do not blend with uninitialized resolve memory (fixes magenta/purple skin).
#ifdef LOCAL
    {
        // Preserve the title's credible diffuse light and fill its holes.
        float3 was = unpack(light[p]);
        if (garbage(was)) was = 0.0;
        float has = dot(was, LUMA);
        float estimate = max(estimate_y, 1e-6);
        float typical = title_light();
        float top = most * max(estimate, typical);
        was *= min(1.0, top / max(has, 1e-6));
        float lack = saturate(1.0 - typical / estimate);
        float hole = typical > 0.0 ? 1.0 - smoothstep(0.05, 0.25, has / typical) : 1.0;
        found = max(was, found * max(lack, hole));
    }
#else
    if (own > 0.0) {
        // (KLBF_NIGHT_LIGHTS, after eikkapine/victory-amd) The title's own light where it is
        // brighter (lamps, headlights), up to `most` times the estimate; magenta (green far
        // under red and blue) is old probe memory, not light.
        float3 was = unpack(light[p]);
        if (was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
        float top = max(estimate_y * most, 1e-6);
        was *= min(1.0, top / max(dot(was, LUMA), 1e-6));
        found = max(found, was);
    }
#endif
    light[p] = pack(found);
}

#ifdef SPECKLE_SCRUB
// Each 8x8 output tile has a one-texel border of estimates. The input to
// the filter stays in group memory, so neighbouring tiles can write in any order.
groupshared float3 tile[10][10];

bool finite_light(float3 c) {
    // Check exponent bits so the test also works under the compiler's float optimizations.
    return all((asuint(c) & 0x7f800000u) != 0x7f800000u);
}

[RootSignature(RS)]
[numthreads(10, 10, 1)]
void raise(uint3 group : SV_GroupID, uint3 lane : SV_GroupThreadID) {
    int2 p = int2(group.xy * 8 + lane.xy) - 1;
    int2 size = int2(width, height);
    bool inside = all(p >= 0) && all(p < size);
    float open = 0.0;
    float3 estimate_here = 0.0;
    if (inside) estimate_here = estimate(p, open);
    tile[lane.y][lane.x] = estimate_here;
    GroupMemoryBarrierWithGroupSync();
    if (!inside || any(lane.xy == 0) || any(lane.xy == 9)) return;

    const int2 cross_offsets[4] = { int2(-1, 0), int2(1, 0), int2(0, -1), int2(0, 1) };
    float3 found = tile[lane.y][lane.x];
    float3 quarter_sum = 0.0;
    float brightest = 0.0;
    uint neighbours = 0, finite_neighbours = 0;
    [unroll]
    for (int i = 0; i < 4; i++) {
        int2 offset = cross_offsets[i];
        int2 q = p + offset;
        if (any(q < 0) || any(q >= size)) continue;
        neighbours++;
        int2 local = int2(lane.xy) + offset;
        float3 sample_light = tile[local.y][local.x];
        if (finite_light(sample_light)) {
            quarter_sum += sample_light * 0.25;
            brightest = max(brightest, dot(sample_light, LUMA));
            finite_neighbours++;
        }
    }
    float brightness = dot(found, LUMA);
    bool isolated = neighbours > 0 && finite_neighbours == neighbours &&
                    brightness > 0.05 && brightness * 0.25 > brightest;
    if (!finite_light(found) || isolated) {
        found = quarter_sum / (0.25 * max(1u, finite_neighbours));
    }
    write_light(p, found, open);
}
#else
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float open;
    float3 found = estimate(p, open);
    write_light(p, found, open);
}
#endif
#endif
#ifdef SKY
// The title's sky probe (R9G9B9E5 cube): what its program for the rays that
// miss (`CS_RayMiss`) returns, more or less.
#ifdef SKYLIT
TextureCube<float3> sky_probe : register(t1);
SamplerState smooth : register(s0);

// Directions spread evenly over the sphere (a Fibonacci spiral).
float3 probe_dir(uint i) {
    float z = 1.0 - (float(i) + 0.5) * (2.0 / PROBE_N);
    float r = sqrt(saturate(1.0 - z * z));
    float a = float(i) * 2.399963;
    return float3(r * cos(a), z, r * sin(a));
}
float3 probe_at(uint i) {
    float3 c = max(sky_probe.SampleLevel(smooth, probe_dir(i), 0.0), 0.0);
    return any(isnan(c)) || any(isinf(c)) ? 0.0 : c;
}

#endif

// At the 160x90 points, as `gather` weighs the cells: the share of them
// that is sky (seen at the far plane), as a mean and a direction.
[RootSignature(RS)]
[numthreads(8, 2, 1)]
void sky_share(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0, share = 0;
    float3 toward = 0, open = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        float s = c.z > 900.0 ? w : 0.0;
        whole += w;
        toward += w * dir;
        share += s;
        open += s * dir;
    }
    whole = max(whole, 1e-6);
    share /= whole;
    sky[at.y * PX + at.x] = float4(open / whole - share * toward / whole, share);
    // Eight bands of height of the whole view (by the cells' directions
    // from the eye, between the lowest and the highest): the share of each
    // that is sky; for directions the screen does not show.
    uint band = at.y * PX + at.x;
    if (band < BANDS) {
        float low = 1.0, high = -1.0;
        for (uint i = 0; i < CELLS; i++) {
            float y = normalize(cells[CELLS + 1 + i].xyz + float3(0, 0, 1e-6)).y;
            low = min(low, y);
            high = max(high, y);
        }
        float tall = max(high - low, 1e-4) / BANDS;
        float counted = 0, clear = 0;
        for (uint j = 0; j < CELLS; j++) {
            float4 c = cells[CELLS + 1 + j];
            float y = normalize(c.xyz + float3(0, 0, 1e-6)).y;
            if (min(uint((y - low) / tall), BANDS - 1) == band) {
                counted += 1.0;
                clear += c.z > 900.0 ? 1.0 : 0.0;
            }
        }
        sky[PX * PY + band] = float4(counted > 0.0 ? clear / counted : -1.0, counted, low, high);
    }
    // The light of the sky probe over all directions (`sky_lit`): a mean of
    // PROBE_N samples, none counting for more than eight times their median
    // (the sun's disc, if the probe has it, does not make the sky bright).
    if (band == BANDS) {
#ifdef SKYLIT
        uint bins[BINS];
        for (uint o = 0; o < BINS; o++) bins[o] = 0;
        for (uint i = 0; i < PROBE_N; i++) bins[octave(dot(probe_at(i), LUMA))] += 1;
        float top = 8.0 * max(quantile(bins, 0.5), 1e-6);
        float3 sum = 0;
        for (uint j = 0; j < PROBE_N; j++) {
            float3 c = probe_at(j);
            float l = dot(c, LUMA);
            sum += l > top ? c * (top / l) : c;
        }
        stats.Store4(PROBE_AT, asuint(float4(sum / PROBE_N, 1.0)));
#else
        stats.Store4(PROBE_AT, uint4(0, 0, 0, 0));
#endif
    }
}
#endif

#ifdef MIRROR
// The reflections the title resolved: what a pixel reflects is no more
// than `most` times the light the estimate has for the reflected direction,
// except where the sky is seen that way; `air` (`least`) times it at least.
RWTexture2D<uint> light : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void mirror(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c;
    float3 n = normal_at(p, size, c);
    // The sky itself.
    if (c.z > 900.0) return;
    float3 r = reflect(normalize(c), n);
    uint q[4];
    float w[4];
    around(p, size, c.z, noise_at(p), q, w);
    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        uint at0 = q[k] * 3;
        sr += w[k] * points[at0];
        sg += w[k] * points[at0 + 1];
        sb += w[k] * points[at0 + 2];
        so += w[k] * sky[q[k]];
        sum += w[k];
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    float3 found = all + 1.5 * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all) * level;
    // Where the sky is seen that way: by the points around for directions
    // into the picture, by the view's bands of height for those back
    // towards the eye (which the screen does not show).
    float near_open = saturate(so.w / sum + 2.0 * dot(so.xyz, r) / sum);
    float4 lowest = sky[PX * PY];
    float b = saturate((r.y - lowest.z) / max(lowest.w - lowest.z, 1e-4)) * BANDS - 0.5;
    uint b0 = uint(clamp(floor(b), 0.0, BANDS - 1.0)), b1 = min(b0 + 1, BANDS - 1);
    float s0 = sky[PX * PY + b0].x, s1 = sky[PX * PY + b1].x;
    s0 = s0 < 0.0 ? max(s1, 0.0) : s0;
    s1 = s1 < 0.0 ? s0 : s1;
    float far_open = lerp(s0, s1, saturate(b - float(b0)));
    float open = lerp(far_open, near_open, saturate(r.z * 2.0));
    // Out of doors (sky in more than a few hundredths of the view) the
    // title's own stays: its sky probe is what is seen there more or less,
    // and what lies behind the eye is not known. Indoors (no sky, or a
    // little through windows) the bound holds.
    float clear = 0, counted = 0;
    for (uint k = 0; k < BANDS; k++) {
        float4 band = sky[PX * PY + k];
        clear += max(band.x, 0.0) * band.y;
        counted += band.y;
    }
    // Either only where the title's own light is the sky's (`sky_lit`): a
    // room with a window that shows sky, or whose lamps its screen traces
    // find, is not out of doors.
    float lit = sky_lit();
    float sky_in_view = smoothstep(0.03, 0.15, clear / max(counted, 1.0));
    open = max(open, lit * max(sky_in_view, outdoors()));
    float3 was = unpack(light[p]);
    float has = dot(was, LUMA);
    // No less than `most` times the title's own typical light either.
    float cap = most * max(dot(found, LUMA), title_light());
    float top = lerp(cap, max(has, cap), open);
    if (has > top) was *= top / max(has, 1e-6);
    if (air > 0.0) was = max(was, air * found);
    light[p] = pack(was);
}
#endif
"#;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1) * 16;
const POINT_BYTES: u64 = 160 * 90 * 48;
const SKY_BYTES: u64 = (160 * 90 + 8) * 16;
const STATS_BYTES: u64 = 256;
const DARK_SIZE: [u32; 2] = [480, 270];

struct ReflectionPasses {
    sky: ID3D12PipelineState,
    skylit: Option<ID3D12PipelineState>,
    mirror: ID3D12PipelineState,
    shares: ID3D12Resource,
}

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    raise: ID3D12PipelineState,
    darks: Option<(ID3D12PipelineState, ID3D12PipelineState)>,
    air: ID3D12PipelineState,
    reflect: ID3D12PipelineState,
    title: Option<[ID3D12PipelineState; 2]>,
    reflections: Option<ReflectionPasses>,
    stats: Option<ID3D12Resource>,
    cells: ID3D12Resource,
    points: ID3D12Resource,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

#[derive(Debug, Default)]
struct Variants {
    local: bool,
    reflections_on: bool,
    skylit: bool,
    scrub: bool,
    darks: bool,
    look: [bool; 2],
}

fn make(
    device: &ID3D12Device,
    buffer: impl Fn(u64) -> Option<ID3D12Resource>,
    variants: &Variants,
) -> windows::core::Result<Pass> {
    let Variants {
        local,
        reflections_on,
        skylit,
        scrub,
        darks,
        look,
    } = *variants;
    let [contrast, sun] = look;
    let views = if darks { "#define DARK_VIEWS\n" } else { "" };
    let contrast = if contrast {
        "#define LOOK_CONTRAST\n"
    } else {
        ""
    };
    let sun = if sun { "#define LOOK_SUN\n" } else { "" };
    let mut root: Option<ID3D12RootSignature> = None;
    let mut pipeline = |part: &str, entry| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::host::compile(
            &format!("{views}{contrast}{sun}#define {part}\n{SOURCE}"),
            entry,
            s!("cs_5_1"),
        )?;
        // SAFETY: the root signature is inside the shader; plain creations.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let keep = pipeline("KEEP", s!("keep"))?;
    let mean = pipeline(
        if local { "KEEP\n#define LOCAL" } else { "KEEP" },
        s!("mean"),
    )?;
    let place = pipeline("PLACE", s!("place"))?;
    let gather = pipeline(
        if local {
            "GATHER\n#define LOCAL"
        } else {
            "GATHER"
        },
        s!("gather"),
    )?;
    let raise_part = match (local, scrub) {
        (false, false) => "RAISE",
        (true, false) => "RAISE\n#define LOCAL",
        (false, true) => "RAISE\n#define SPECKLE_SCRUB",
        (true, true) => "RAISE\n#define LOCAL\n#define SPECKLE_SCRUB",
    };
    let raise = pipeline(raise_part, s!("raise"))?;
    let air = pipeline(
        if local { "AIR\n#define LOCAL" } else { "AIR" },
        s!("clear_air"),
    )?;
    let reflect = pipeline("REFLECT", s!("hold_reflection"))?;
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    let title = if local || reflections_on {
        Some([
            pipeline("TITLE", s!("tally"))?,
            pipeline("TITLE", s!("typical"))?,
        ])
    } else {
        None
    };
    let reflections = if reflections_on {
        Some(ReflectionPasses {
            sky: pipeline("SKY", s!("sky_share"))?,
            skylit: skylit
                .then(|| pipeline("SKY\n#define SKYLIT", s!("sky_share")))
                .transpose()?,
            mirror: pipeline("MIRROR", s!("mirror"))?,
            shares: made(SKY_BYTES)?,
        })
    } else {
        None
    };
    let (darks, dark_bytes) = if darks {
        let keep = pipeline("KEEP", s!("keep_darkness"))?;
        let raise = pipeline(&format!("{raise_part}\n#define RAISE_DARKS"), s!("raise"))?;
        (
            Some((keep, raise)),
            u64::from(DARK_SIZE[0]) * u64::from(DARK_SIZE[1]) * 16,
        )
    } else {
        (None, 0)
    };
    let stats = title.as_ref().map(|_| made(STATS_BYTES)).transpose()?;
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        keep,
        mean,
        place,
        gather,
        raise,
        darks,
        air,
        reflect,
        title,
        reflections,
        stats,
        cells: made(CELL_BYTES + dark_bytes)?,
        points: made(POINT_BYTES)?,
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        make(
            &host.device,
            |bytes| host.uav_buffer(bytes),
            &Variants {
                local: local(),
                reflections_on: reflect_level() > 0.0,
                skylit: skylit(),
                scrub: speckle_scrub(),
                darks: darks() > 0.0,
                look: look().map(|v| v > 0.0),
            },
        )
        .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light"))
        .ok()
    })
    .as_ref()
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        ..Default::default()
    };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// Whether the light of a frame has been kept: the estimate has something
/// to begin with.
static KEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The opaque resolve can run before the diffuse gather. Use the last
/// recorded estimate only at the same resolution.
static GATHERED_SIZE: Mutex<[u32; 2]> = Mutex::new([0; 2]);

/// What the passes read and write, as views in the heap the list has set.
pub(crate) struct Views {
    /// The image the title's program just wrote.
    pub(crate) image: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The scene's depth for the diffuse and opaque reflection resolves.
    pub(crate) depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The title's packed material occlusion, when available for a resolve.
    pub(crate) material: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// The size of the image, and how many slices it has.
    pub(crate) size: [u32; 2],
    pub(crate) slices: u32,
    pub(crate) probe: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
}

fn sky_probe(
    enabled: bool,
    probe: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
    probe.filter(|_| enabled)
}

fn follow(role: Role) -> f32 {
    if role != Role::Radiance || !local() {
        return 0.04;
    }
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms() + 1;
    let last = LAST.swap(now, Relaxed);
    let elapsed = now.saturating_sub(last).max(1);
    let ms = if last == 0 || elapsed > 1_000 {
        33.0
    } else {
        elapsed as f32
    };
    1.0 - (-ms / 250.0).exp()
}

fn reflection_words(level: f32, [most, least]: [f32; 2], [width, height]: [u32; 2]) -> [u32; 15] {
    let mut words = [0; 15];
    words[0] = level.to_bits();
    words[4] = 0.1f32.to_bits();
    words[5] = 0.45f32.to_bits();
    words[6] = width;
    words[7] = height;
    words[9] = most.to_bits();
    words[10] = least.to_bits();
    words
}

/// After the title's program of that role, in `list` with the program's view
/// heap set. Replaces the list's compute root signature and pipeline; false
/// if it recorded nothing.
pub(crate) fn after(list: &HostList, role: Role, views: &Views) -> bool {
    use std::sync::atomic::Ordering;
    let reflect = reflect_level();
    let (level, constant) = match set() {
        Set::Off => (0.0, 0.0),
        Set::Estimate(level) => (level, 0.0),
        Set::Constant(level) => (0.0, level),
    };
    let kept = KEPT.load(Ordering::Relaxed);
    let gather = kept && (constant == 0.0 || reflect > 0.0);
    if !enabled(role)
        || role == Role::WaterResolve
        || (role != Role::Radiance && constant == 0.0 && !kept)
        || (role == Role::Air && (constant > 0.0 || air() == 0.0))
        || (role == Role::Reflect && constant > 0.0)
    {
        return false;
    }
    if role == Role::Reflections
        && *GATHERED_SIZE.lock().unwrap_or_else(|e| e.into_inner()) != views.size
    {
        return false;
    }
    let Some(pass) = pass() else {
        return false;
    };
    // The first two of each role (one role's lines hid another's).
    static SAID: Mutex<[u32; 6]> = Mutex::new([0; 6]);
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        let n = &mut said[role as usize];
        if *n < 2 {
            *n += 1;
            tracing::info!(?role, size = ?views.size, level, constant, "a stand-in for the indirect light");
        }
    }
    list.keep(&pass.cells);
    list.keep(&pass.points);
    if let Some(stats) = &pass.stats {
        list.keep(stats);
    }
    let reflections = pass
        .reflections
        .as_ref()
        .filter(|_| role == Role::Reflections);
    let probe = sky_probe(views.probe.is_some() && skylit(), views.probe);
    if let Some(reflections) = reflections {
        list.keep(&reflections.shares);
    }
    let [strength, radius] = shade();
    let floats = [level, constant, strength, radius, 0.1, 0.45];
    let mut words = [0u32; 15];
    for (to, v) in words.iter_mut().zip(floats) {
        *to = v.to_bits();
    }
    words[6] = views.size[0];
    words[7] = views.size[1];
    words[8] = follow(role).to_bits();
    words[9] = if role == Role::Reflect { 1.0f32 } else { 4.0 }.to_bits();
    words[10] = air().to_bits();
    words[11] = if night_lights() { 1.0f32 } else { 0.0 }.to_bits();
    words[12] = saturation().to_bits();
    let [direction, floor] = direction();
    words[13] = direction.to_bits();
    words[14] = floor.to_bits();
    if reflections.is_some() {
        words = reflection_words(reflect, reflect_limits(), views.size);
    }
    let l = &list.list;
    // SAFETY: an open list with the heap of the views set; the title's
    // program has just used both views, so their textures are in the states
    // these views need; buffers the list keeps.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        let [contrast, sun] = look();
        if contrast > 0.0 || sun > 0.0 {
            let extra = [darks(), contrast, sun].map(f32::to_bits);
            l.SetComputeRoot32BitConstants(0, extra.len() as u32, extra.as_ptr().cast(), 15);
        } else if pass.darks.is_some() {
            l.SetComputeRoot32BitConstant(0, darks().to_bits(), 15);
        }
        l.SetComputeRootDescriptorTable(1, views.depth);
        l.SetComputeRootDescriptorTable(2, views.image);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        if let Some(stats) = &pass.stats {
            l.SetComputeRootUnorderedAccessView(5, stats.GetGPUVirtualAddress());
        }
        if let Some(reflections) = reflections {
            l.SetComputeRootUnorderedAccessView(6, reflections.shares.GetGPUVirtualAddress());
            if let Some(probe) = probe {
                l.SetComputeRootDescriptorTable(7, probe);
            }
        }
        let run = |pso: &ID3D12PipelineState, x, y, z| {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
        };
        match role {
            Role::Radiance => {
                run(&pass.keep, 8, 9, 1);
                run(&pass.mean, 1, 1, 1);
                if let Some((keep, _)) = &pass.darks {
                    run(keep, DARK_SIZE[0].div_ceil(8), DARK_SIZE[1].div_ceil(8), 1);
                }
                KEPT.store(true, Ordering::Relaxed);
            }
            Role::Reflect => run(
                &pass.reflect,
                views.size[0].div_ceil(8),
                views.size[1].div_ceil(8),
                1,
            ),
            Role::Reflections => {
                let reflections = reflections.expect("reflection passes when enabled");
                let sky = reflections
                    .skylit
                    .as_ref()
                    .filter(|_| probe.is_some())
                    .unwrap_or(&reflections.sky);
                run(sky, 20, 45, 1);
                run(
                    &reflections.mirror,
                    views.size[0].div_ceil(8),
                    views.size[1].div_ceil(8),
                    1,
                );
            }
            Role::WaterResolve => {}
            Role::Air => run(
                &pass.air,
                views.size[0].div_ceil(8),
                views.size[1].div_ceil(8),
                views.slices.div_ceil(2),
            ),
            Role::Resolve => {
                if gather {
                    run(&pass.place, 8, 9, 1);
                    run(&pass.gather, 20, 45, 1);
                    if let Some([tally, typical]) = &pass.title {
                        run(tally, 20, 45, 1);
                        run(typical, 1, 1, 1);
                    }
                    if reflect > 0.0 {
                        *GATHERED_SIZE.lock().unwrap_or_else(|e| e.into_inner()) = views.size;
                    }
                }
                if level > 0.0 || constant > 0.0 {
                    let raise = match (&pass.darks, views.material) {
                        (Some((_, raise)), Some(material)) if kept => {
                            // Diffuse material and the reflection sky probe use t1 in different passes.
                            l.SetComputeRootDescriptorTable(7, material);
                            raise
                        }
                        _ => &pass.raise,
                    };
                    run(
                        raise,
                        views.size[0].div_ceil(8),
                        views.size[1].div_ceil(8),
                        1,
                    );
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(parse(""), Set::Off);
        assert_eq!(parse("off"), Set::Off);
        assert_eq!(parse("0"), Set::Off);
        assert_eq!(parse("0.8"), Set::Estimate(0.8));
        assert_eq!(parse("constant:0.3"), Set::Constant(0.3));
        assert_eq!(parse("constant:nan"), Set::Off);
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(
            role(b"..CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped.."),
            Some(Role::Resolve)
        );
        assert_eq!(
            role(b"..CS_CacheScreenSpaceRadiance_eed2fc35.."),
            Some(Role::Radiance)
        );
        assert_eq!(
            role(b"CS_AccumulateLocalLightInscatteringVolume_7e2f5eef"),
            Some(Role::Air)
        );
        assert_eq!(role(b"CS_TemporalResolve"), None);
        let opaque = b"..CS_TemporalResolve2_Opaque_FrameStatistics_357e0818_Wrapped..";
        assert_eq!(role_with_reflections(opaque, true), Some(Role::Reflections));
        assert_eq!(role_with_reflections(opaque, false), None);
        assert_eq!(
            role_with_reflections(b"CS_TemporalResolve2_Water_1234", true),
            None
        );
    }

    #[test]
    fn water_is_noted() {
        note_water(0x1234);
        assert!(is_water(0x1234));
        for r in 0..8 {
            note_water(r);
        }
        assert!(!is_water(0x1234));
        assert!(is_water(7));
    }

    /// The views the stand-in takes are among those the title's programs
    /// read (`VICTORY_TEST_CONTAINERS`: a folder of containers by hash,
    /// as the frame replayer keeps them: `C:\victory-captures\containers`).
    #[test]
    #[ignore = "needs the title's containers"]
    fn the_views_are_read_by_the_programs() {
        use victory_shader::{Container, FourCC, ResourceType, RootType};
        let folder = victory_core::env::var("VICTORY_TEST_CONTAINERS")
            .unwrap_or_else(|_| r"C:\victory-captures\containers".into());
        let used = |hash: &str| {
            let bytes = std::fs::read(format!("{folder}\\{hash}.cdxil")).expect("the container");
            let c = Container::parse(&bytes).expect("a container");
            let part = c
                .part(FourCC::DXIL)
                .or(c.part(FourCC::ACCC))
                .expect("a program");
            let programs = victory_shader::native_programs(part.data).expect("programs");
            programs
                .into_iter()
                .flat_map(|p| p.used)
                .collect::<Vec<_>>()
        };
        let has =
            |used: &[victory_shader::UsedResource], kind: ResourceType, (slot, at): (u8, u32)| {
                used.iter().any(|u| {
                    u.kind == kind
                        && u.root == RootType::Table
                        && (u.slot, u.table_offset_dwords) == (slot, at)
                })
            };
        // CS_ScreenProbes_TemporalResolve_ReflectiveCaustics.
        let resolve = used("34fb51b8a0312e82");
        for u in resolve.iter().filter(|u| u.slot == 0) {
            eprintln!(
                "resolve {:?} {:?} slot {} at {}",
                u.kind, u.root, u.slot, u.table_offset_dwords
            );
        }
        assert!(
            has(&resolve, ResourceType::Uav, LIGHT)
                && has(&resolve, ResourceType::Srv, DEPTH_PLANE)
        );
        // CS_TemporalResolve2_Opaque_FrameStatistics.
        let reflect = used("71883e40620a567a");
        for u in &reflect {
            eprintln!(
                "{:?} {:?} slot {} at {}",
                u.kind, u.root, u.slot, u.table_offset_dwords
            );
        }
        assert!(
            REFLECTED
                .iter()
                .any(|&at| has(&reflect, ResourceType::Uav, at)),
            "the reflections"
        );
        assert!(has(&reflect, ResourceType::Srv, REFLECT_DEPTH), "the depth");
        assert!(has(&reflect, ResourceType::Srv, SKY_PROBE), "the sky probe");
    }

    #[test]
    fn the_passes_compile() {
        for (part, entry) in [
            ("KEEP", s!("keep")),
            ("KEEP", s!("mean")),
            ("KEEP\n#define LOCAL", s!("mean")),
            ("PLACE", s!("place")),
            ("GATHER", s!("gather")),
            ("GATHER\n#define LOCAL", s!("gather")),
            ("TITLE", s!("tally")),
            ("TITLE", s!("typical")),
            ("RAISE", s!("raise")),
            ("RAISE\n#define LOCAL", s!("raise")),
            ("AIR", s!("clear_air")),
            ("AIR\n#define LOCAL", s!("clear_air")),
            ("REFLECT", s!("hold_reflection")),
            ("SKY", s!("sky_share")),
            ("SKY\n#define SKYLIT", s!("sky_share")),
            ("MIRROR", s!("mirror")),
        ] {
            crate::host::compile(&format!("#define {part}\n{SOURCE}"), entry, s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{part}: {e}"));
        }
        assert!(SOURCE.contains("#define TITLE_AT 192\n"));
        assert!(SOURCE.contains("#define SCALE_AT 200\n"));
        assert!(SOURCE.contains("#define PROBE_AT 208\n"));
        const { assert!(208 + 16 <= STATS_BYTES) };
    }

    #[test]
    fn reflect_settings() {
        assert_eq!(reflect_parse(None), 0.0);
        assert_eq!(reflect_parse(Some("1")), 1.0);
        assert_eq!(reflect_parse(Some("on")), 1.0);
        assert_eq!(reflect_parse(Some("0.5")), 0.5);
        assert_eq!(reflect_parse(Some("off")), 0.0);
        assert_eq!(reflect_parse(Some("0")), 0.0);
        let words = reflection_words(0.7, [2.0, 0.25], [2560, 1440]);
        assert_eq!(f32::from_bits(words[0]), 0.7);
        assert_eq!((words[6], words[7]), (2560, 1440));
        assert_eq!(
            (f32::from_bits(words[9]), f32::from_bits(words[10])),
            (2.0, 0.25)
        );
    }

    #[test]
    fn skylit_requires_its_switch_and_a_probe() {
        let probe = Some(D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 1 });
        assert!(sky_probe(opt_in(Some("1".as_ref())), probe).is_some());
        assert!(sky_probe(opt_in(None), probe).is_none());
        assert!(sky_probe(opt_in(Some("0".as_ref())), probe).is_none());
        assert!(sky_probe(true, None).is_none());
    }

    #[test]
    fn local_requires_its_switch_and_an_estimate() {
        assert!(local_enabled(Set::Estimate(1.0), Some("1".as_ref())));
        assert!(!local_enabled(Set::Estimate(1.0), None));
        assert!(!local_enabled(Set::Estimate(1.0), Some("0".as_ref())));
        assert!(!local_enabled(Set::Constant(1.0), Some("1".as_ref())));
        assert!(!local_enabled(Set::Off, Some("1".as_ref())));
    }

    /// The passes compile with the system's compiler and the host takes them.
    #[test]
    fn the_passes_build() {
        let host = host().expect("a D3D12 host for the ambient pipelines");
        for mask in 0..32u32 {
            let enabled = |bit: u32| (mask & (1 << bit)) != 0;
            // Build both sky variants once per root constant count. The
            // other switches do not affect either reflection shader.
            let variants = Variants {
                local: enabled(0),
                reflections_on: matches!(mask, 0 | 4 | 8),
                skylit: true,
                scrub: enabled(1),
                darks: enabled(2),
                look: [enabled(3), enabled(4)],
            };
            make(&host.device, |bytes| host.uav_buffer(bytes), &variants)
                .unwrap_or_else(|e| panic!("{variants:?}: {e}"));
        }
        make(
            &host.device,
            |bytes| host.uav_buffer(bytes),
            &Variants::default(),
        )
        .expect("the baseline passes with every switch off");
    }
}
