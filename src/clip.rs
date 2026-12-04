//! The game client's movement clipper (client-next foundation/navigation/clipper.ts and its
//! closure: object-navigation.ts, dungeon-ownership.ts terrainOwnerPath/dungeonOwnerPath,
//! topology.ts, owned-start.ts, contact-response.ts, vertex-direction.ts, region-move.ts,
//! spatial-index.ts), ported for outdoor regions. The route search on top of it is route_search.rs.
//!
//! The flat grid (nav.rs) treats every blocked terrain tile as solid; the clipper knows that a
//! walker entering an object through its outline walks that object's floor (town gates, bridges,
//! decks over blocked terrain), exactly as the server's movement authority does.
//!
//! Numbers follow the TypeScript: f64 everywhere, f32 rounding (`fr`) only where it calls
//! Math.fround. Dungeon paths (navigation events, resident-only products) are not ported.
//!
//! Differences from the TypeScript, none of which changes a result:
//! - broad phases are uniform bucket grids (spatial-index.ts uses box trees); candidates come in
//!   ascending id order as there, and the clip's per-object contact loop and terrainVisit only
//!   visit objects/rectangles whose box touches the chord (the others cannot meet it);
//! - without an owner path the terrain and edge contact tests take the same arguments, so the
//!   result of one is used for both;
//! - placements carry no obstacles outdoors (navigation.ts never sets them), so
//!   navObstacleContact is not ported; slide normals are computed but not returned;
//! - a thrown error inside a clip (malformed mesh data) refuses the move (None).
//!
//! Parts (the movement clipper) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::{
    collections::HashSet,
    sync::Arc,
};

use anyhow::{anyhow, bail, Result};

use crate::{
    nav::{Mesh, Product},
    route_search::Memory,
    wire::Pos,
};

const RS: f64 = 1920.0;
const NONE_CELL: u32 = 65535;

fn fr(x: f64) -> f64 {
    x as f32 as f64
}

fn sector_x(r: u16) -> i32 {
    (r & 0xff) as i32
}

fn sector_y(r: u16) -> i32 {
    ((r >> 8) & 0x7f) as i32
}

/// world-space.ts regionOffsetXZ (outdoor).
fn region_offset(from: u16, to: u16) -> (f64, f64) {
    ((sector_x(to) - sector_x(from)) as f64 * RS, (sector_y(to) - sector_y(from)) as f64 * RS)
}

/// A pose in its region's frame, with height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub region: u16,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Pose {
    pub fn of(p: &Pos) -> Pose {
        Pose { region: p.region, x: p.x as f64, y: p.y as f64, z: p.z as f64 }
    }
    pub fn pos(&self) -> Pos {
        Pos { region: self.region, x: self.x as f32, y: self.y as f32, z: self.z as f32 }
    }
}

// ───────────────────────────── broad phase (spatial-index.ts) ─────────────────────────────

/// Boxes in a uniform bucket grid; a query returns every box overlapping it, ascending, as the
/// box trees of spatial-index.ts do (candidates only: the narrow phase decides).
#[derive(Debug, Default)]
pub struct BoxIndex {
    x0: f64,
    z0: f64,
    size: f64,
    nx: usize,
    nz: usize,
    buckets: Vec<Vec<u32>>,
    boxes: Vec<[f64; 4]>,
}

impl BoxIndex {
    pub fn new(boxes: Vec<[f64; 4]>) -> BoxIndex {
        if boxes.is_empty() {
            return BoxIndex::default();
        }
        let (mut x0, mut z0, mut x1, mut z1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for b in &boxes {
            x0 = x0.min(b[0]);
            z0 = z0.min(b[1]);
            x1 = x1.max(b[2]);
            z1 = z1.max(b[3]);
        }
        let extent = (x1 - x0).max(z1 - z0).max(1.0);
        let per = ((boxes.len() as f64).sqrt().ceil() as usize).clamp(1, 128);
        let size = (extent / per as f64).max(1.0);
        let nx = (((x1 - x0) / size).floor() as usize + 1).min(256);
        let nz = (((z1 - z0) / size).floor() as usize + 1).min(256);
        let mut buckets = vec![vec![]; nx * nz];
        for (i, b) in boxes.iter().enumerate() {
            let (a, c) = (Self::slot(b[0], x0, size, nx), Self::slot(b[2], x0, size, nx));
            let (d, e) = (Self::slot(b[1], z0, size, nz), Self::slot(b[3], z0, size, nz));
            for z in d..=e {
                for x in a..=c {
                    buckets[z * nx + x].push(i as u32);
                }
            }
        }
        BoxIndex { x0, z0, size, nx, nz, buckets, boxes }
    }

    /// The heap its buckets and boxes hold.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.buckets.capacity() * std::mem::size_of::<Vec<u32>>() + self.buckets.iter().map(|b| b.capacity() * 4).sum::<usize>() + self.boxes.capacity() * 32
    }

    fn slot(v: f64, o: f64, size: f64, n: usize) -> usize {
        (((v - o) / size).floor().max(0.0) as usize).min(n - 1)
    }

    /// Ids of the boxes overlapping [min x, min z, max x, max z], ascending.
    pub fn query(&self, q: [f64; 4]) -> Vec<u32> {
        let mut out = vec![];
        if self.boxes.is_empty() || q[2] < self.x0 || q[3] < self.z0 {
            return out;
        }
        let (a, c) = (Self::slot(q[0], self.x0, self.size, self.nx), Self::slot(q[2], self.x0, self.size, self.nx));
        let (d, e) = (Self::slot(q[1], self.z0, self.size, self.nz), Self::slot(q[3], self.z0, self.size, self.nz));
        for z in d..=e {
            for x in a..=c {
                for &i in &self.buckets[z * self.nx + x] {
                    let b = &self.boxes[i as usize];
                    if q[2] >= b[0] && q[0] <= b[2] && q[3] >= b[1] && q[1] <= b[3] {
                        out.push(i);
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// spatial-index.ts rectangle: the chord's box (padded).
fn rect(a: &[f64], b: &[f64]) -> [f64; 4] {
    const PAD: f64 = 1e-4;
    [a[0].min(b[0]) - PAD, a[2].min(b[2]) - PAD, a[0].max(b[0]) + PAD, a[2].max(b[2]) + PAD]
}

/// The cell and edge broad phases of one mesh, in object space (padded wider than the client's so
/// the candidate set is never smaller).
pub(crate) fn mesh_indices(verts: &[[f32; 3]], cells: &[[u16; 3]], edges: &[[u32; 6]]) -> (BoxIndex, BoxIndex) {
    let bounds = |ids: &[usize]| {
        let (mut x, mut z, mut xx, mut zz) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for &i in ids {
            let v = verts[i];
            x = x.min(v[0] as f64);
            z = z.min(v[2] as f64);
            xx = xx.max(v[0] as f64);
            zz = zz.max(v[2] as f64);
        }
        [x - 1e-3, z - 1e-3, xx + 1e-3, zz + 1e-3]
    };
    let c = cells.iter().map(|c| bounds(&[c[0] as usize, c[1] as usize, c[2] as usize])).collect();
    let e = edges.iter().map(|e| bounds(&[e[0] as usize, e[1] as usize])).collect();
    (BoxIndex::new(c), BoxIndex::new(e))
}

// ───────────────────────────── placements ─────────────────────────────

#[derive(Debug, Clone, Copy)]
pub struct Link {
    pub target: usize,
    pub target_edge: usize,
    pub edge: usize,
}

/// One placed object (contracts NavPlacement) in the window frame (the product region's origin).
#[derive(Debug)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    c: f64,
    s: f64,
    pub mesh: Arc<Mesh>,
    /// terrainObjectCells rectangles (None: the region publishes no registration).
    pub terrain_cells: Option<Vec<[f64; 4]>>,
    terrain_index: BoxIndex,
    pub links: Vec<Link>,
}

impl Placement {
    pub fn new(x: f64, y: f64, z: f64, yaw: f64, mesh: Arc<Mesh>, terrain_cells: Option<Vec<[f64; 4]>>) -> Placement {
        let terrain_index = BoxIndex::new(terrain_cells.iter().flatten().map(|r| [r[0] - 1e-3, r[1] - 1e-3, r[2] + 1e-3, r[3] + 1e-3]).collect());
        Placement { x, y, z, yaw, c: yaw.cos(), s: yaw.sin(), mesh, terrain_cells, terrain_index, links: vec![] }
    }
    /// object-navigation.ts navLocal.
    fn local(&self, p: &[f64]) -> [f64; 3] {
        let (dx, dz) = (p[0] - self.x, p[2] - self.z);
        [self.c * dx + self.s * dz, p[1] - self.y, -self.s * dx + self.c * dz]
    }
    fn v(&self, id: u32) -> [f64; 3] {
        let v = self.mesh.verts[id as usize];
        [v[0] as f64, v[1] as f64, v[2] as f64]
    }
}

fn vert(m: &Mesh, id: usize) -> [f64; 3] {
    let v = m.verts[id];
    [v[0] as f64, v[1] as f64, v[2] as f64]
}

/// Sum of thirds of a cell's x and z (the `cx += v / 3` form).
fn centroid_thirds(m: &Mesh, cell: usize) -> (f64, f64) {
    let (mut cx, mut cz) = (0.0, 0.0);
    for k in 0..3 {
        let v = vert(m, m.cells[cell][k] as usize);
        cx += v[0] / 3.0;
        cz += v[2] / 3.0;
    }
    (cx, cz)
}

/// object-navigation.ts navHeight.
fn nav_height(m: &Mesh, x: f64, z: f64, hint: f64, cell: Option<usize>) -> Option<f64> {
    let b = &m.bounds;
    if x < b[0] || x > b[3] || z < b[2] || z > b[5] {
        return None;
    }
    let ids: Vec<u32> = match cell {
        Some(c) => {
            if c >= m.cells.len() {
                return None;
            }
            vec![c as u32]
        }
        None => m.cell_index.query([x - 1e-4, z - 1e-4, x + 1e-4, z + 1e-4]),
    };
    let (mut best, mut delta) = (None, f64::INFINITY);
    for i in ids {
        let c = m.cells[i as usize];
        let (a, b, cc) = (vert(m, c[0] as usize), vert(m, c[1] as usize), vert(m, c[2] as usize));
        let (ax, az) = (a[0], a[2]);
        let (bx, bz, cx, cz) = (b[0] - ax, b[2] - az, cc[0] - ax, cc[2] - az);
        let den = bx * cz - bz * cx;
        if den.abs() < 1e-10 {
            continue;
        }
        let u = ((x - ax) * cz - (z - az) * cx) / den;
        let w = (bx * (z - az) - bz * (x - ax)) / den;
        if u < -1e-6 || w < -1e-6 || u + w > 1.000001 {
            continue;
        }
        let y = a[1] + u * (b[1] - a[1]) + w * (cc[1] - a[1]);
        if (y - hint).abs() < delta {
            best = Some(y);
            delta = (y - hint).abs();
        }
    }
    best
}

/// object-navigation.ts terrainVisit.
fn terrain_visit(pl: &Placement, from: &[f64], to: &[f64]) -> f64 {
    let Some(cells) = &pl.terrain_cells else { return 0.0 };
    let mut best = f64::INFINITY;
    // Only rectangles touching the chord's box can contain a point of it.
    for i in pl.terrain_index.query(rect(from, to)) {
        let r = &cells[i as usize];
        let (mut lo, mut hi, mut ok) = (0.0f64, 1.0f64, true);
        for (p, q, a, b) in [(from[0], to[0] - from[0], r[0], r[2]), (from[2], to[2] - from[2], r[1], r[3])] {
            if q.abs() < 1e-12 {
                if p < a || p > b {
                    ok = false;
                    break;
                }
                continue;
            }
            let (mut t0, mut t1) = ((a - p) / q, (b - p) / q);
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            lo = lo.max(t0);
            hi = hi.min(t1);
            if lo > hi {
                ok = false;
                break;
            }
        }
        if ok && lo < best {
            best = lo;
        }
    }
    best
}

// ───────────────────────────── contact-response.ts / vertex-direction.ts ─────────────────────────────

const SEAM: f64 = 0.19999998807907104;

fn cell_entry(center: [f64; 2], hit: [f64; 2]) -> [f64; 2] {
    let (mut x, mut z) = (fr(fr(center[0]) - fr(hit[0])), fr(fr(center[1]) - fr(hit[1])));
    let length = fr(fr(x * x + z * z).sqrt());
    if length > SEAM {
        let inverse = fr(1.0 / length);
        x = fr(fr(x * inverse) * SEAM);
        z = fr(fr(z * inverse) * SEAM);
    }
    [fr(fr(hit[0]) + x), fr(fr(hit[1]) + z)]
}

struct Response {
    point: [f64; 2],
    status: u32,
}

fn edge_response(center: [f64; 2], hit: [f64; 2], requested: [f64; 2], flags: u32, block_through: bool, budget: u32) -> Result<Response> {
    if flags & 4 != 0 {
        bail!("outline response requires an outline edge");
    }
    if budget == 0 {
        return Ok(Response { point: requested, status: 0x20 });
    }
    let inside = cell_entry(center, hit);
    let portal = if flags & 8 != 0 { 2 } else { 0 };
    if block_through && flags & 0x12 != 0 {
        return Ok(Response { point: inside, status: portal | 1 });
    }
    Ok(Response { point: [fr(2.0 * fr(hit[0]) - inside[0]), fr(2.0 * fr(hit[1]) - inside[1])], status: portal | 0x10 })
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = fr(fr(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt());
    let inverse = if length > 0.0 { fr(1.0 / length) } else { 0.0 };
    [fr(v[0] * inverse), fr(v[1] * inverse), fr(v[2] * inverse)]
}

fn slide_normal(a: [f64; 3], b: [f64; 3], start: [f64; 3], requested: [f64; 3]) -> [f64; 3] {
    let edge = normalize([fr(b[0] - a[0]), fr(b[1] - a[1]), fr(b[2] - a[2])]);
    let rem = normalize([fr(requested[0] - start[0]), fr(requested[1] - start[1]), fr(requested[2] - start[2])]);
    let sign = if rem[0] * edge[0] + rem[1] * edge[1] + rem[2] * edge[2] < 0.0 { -1.0 } else { 1.0 };
    [fr(-edge[2] * sign), 0.0, fr(edge[0] * sign)]
}

fn vertex_direction(index: u8) -> [f64; 2] {
    let angle = fr(index as f64 * 0.024543600156903267);
    [fr(angle.cos()), -fr(angle.sin())]
}

fn outside_edge_start(source: [f64; 2], hit: [f64; 2], a: [f64; 2], b: [f64; 2], da: u8, db: u8) -> [f64; 2] {
    let distance = |v: [f64; 2]| {
        let (x, z) = (fr(v[0] - hit[0]), fr(v[1] - hit[1]));
        fr(x * x + z * z)
    };
    let n = vertex_direction(if distance(a) < distance(b) { da } else { db });
    let scale = 0.009999999776482582;
    [fr(fr(source[0]) + fr(n[0] * scale)), fr(fr(source[1]) + fr(n[1] * scale))]
}

// ───────────────────────────── owned-start.ts ─────────────────────────────

fn owned_cell_start(m: &Mesh, cell: usize, x: f64, z: f64) -> [f64; 2] {
    let Some(ids) = m.cells.get(cell) else { return [x, z] };
    let pts: Vec<[f64; 2]> = ids.iter().map(|&i| {
        let v = vert(m, i as usize);
        [v[0], v[2]]
    }).collect();
    let cx = fr((0.0 + pts[0][0] + pts[1][0] + pts[2][0]) / 3.0);
    let cz = fr((0.0 + pts[0][1] + pts[1][1] + pts[2][1]) / 3.0);
    let (mut outside, mut boundary) = (false, false);
    for i in 0..3 {
        let (a, b) = (pts[i], pts[(i + 1) % 3]);
        let (sx, sz) = (fr(b[0] - a[0]), fr(b[1] - a[1]));
        let side = fr(sz * fr(x - a[0]) - sx * fr(z - a[1]));
        let inside = sz * (cx - a[0]) - sx * (cz - a[1]);
        if side * inside < 0.0 {
            outside = true;
        }
        if side == 0.0 {
            boundary = true;
        }
    }
    if !outside {
        return if boundary { cell_entry([cx, cz], [x, z]) } else { [x, z] };
    }
    let (dx, dz) = (fr(cx - fr(x)), fr(cz - fr(z)));
    for i in 0..3 {
        let (a, b) = (pts[i], pts[(i + 1) % 3]);
        let (sx, sz) = (fr(b[0] - a[0]), fr(b[1] - a[1]));
        let den = fr(dx * sz - dz * sx);
        if den == 0.0 {
            continue;
        }
        let t = fr(fr((a[0] - x) * sz - (a[1] - z) * sx) / den);
        let u = fr(fr((a[0] - x) * dz - (a[1] - z) * dx) / den);
        if t > 0.0 && t <= 1.0 && u >= 0.0 && u < 1.0 {
            return cell_entry([cx, cz], [fr(fr(x) + dx * t), fr(fr(z) + dz * t)]);
        }
    }
    [x, z]
}

fn owned_placement_start(p: &Placement, cell: usize, point: [f64; 3]) -> [f64; 3] {
    let q = p.local(&point);
    let a = owned_cell_start(&p.mesh, cell, q[0], q[2]);
    if a[0] == q[0] && a[1] == q[2] {
        return point;
    }
    [p.c * a[0] - p.s * a[1] + p.x, point[1], p.s * a[0] + p.c * a[1] + p.z]
}

// ───────────────────────────── topology.ts ─────────────────────────────

#[derive(Debug)]
struct LinkEdge {
    a: [f64; 3],
    b: [f64; 3],
    cx: f64,
    cz: f64,
    min_x: f64,
    max_x: f64,
    min_z: f64,
    max_z: f64,
}

#[derive(Debug)]
struct RegionLink {
    source: usize,
    link: Link,
    se: LinkEdge,
    te: LinkEdge,
    min_x: f64,
    max_x: f64,
    min_z: f64,
    max_z: f64,
}

#[derive(Debug, Clone, Copy)]
struct Passage {
    source: usize,
    target: usize,
    edge: usize,
    target_edge: usize,
    from: f64,
    to: f64,
}

fn endpoint(p: &Placement, edge: usize, end: usize) -> [f64; 3] {
    let v = p.v(p.mesh.edges[edge][end]);
    [fr(p.c * v[0] - p.s * v[2] + p.x), fr(v[1] + p.y), fr(p.s * v[0] + p.c * v[2] + p.z)]
}

fn link_edge(p: &Placement, edge: usize) -> LinkEdge {
    let (a, b) = (endpoint(p, edge, 0), endpoint(p, edge, 1));
    let cell = p.mesh.edges[edge][2] as usize;
    let (mut cx, mut cz) = (0.0, 0.0);
    for k in 0..3 {
        let v = p.v(p.mesh.cells[cell][k] as u32);
        cx += (p.yaw.cos() * v[0] - p.yaw.sin() * v[2] + p.x) / 3.0;
        cz += (p.yaw.sin() * v[0] + p.yaw.cos() * v[2] + p.z) / 3.0;
    }
    LinkEdge { a, b, cx, cz, min_x: a[0].min(b[0]), max_x: a[0].max(b[0]), min_z: a[2].min(b[2]), max_z: a[2].max(b[2]) }
}

// ───────────────────────────── ownership (dungeon-ownership.ts) ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub placement: usize,
    pub cell: usize,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    placement: usize,
    cell: usize,
    from: f64,
    to: f64,
}

#[derive(Debug, Default)]
struct OwnerPath {
    spans: Vec<Span>,
    stop: f64,
    owner: Option<Owner>,
    bridges: Vec<(f64, f64)>,
}

#[derive(Debug, Clone)]
struct Contact {
    fraction: f64,
    point: Option<[f64; 3]>,
    visit: f64,
    status: u32,
}

struct Transfer {
    fraction: f64,
    point: [f64; 3],
    owner: Owner,
    status: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Tile {
    Open,
    Blocked,
    Unknown,
}

// ───────────────────────────── the clipper ─────────────────────────────

/// The clipper installed for one product (clipper.ts).
pub struct Clipper {
    objects: Vec<Placement>,
    index: BoxIndex,
    links: Vec<RegionLink>,
    /// The route search's own.
    pub(crate) memory: Memory,
}

impl Clipper {
    /// admission.ts validateLinks plus the index build of install.
    pub fn new(_region: u16, objects: Vec<Placement>) -> Result<Clipper> {
        for p in &objects {
            let mut seen = HashSet::new();
            for l in &p.links {
                let q = objects.get(l.target).ok_or_else(|| anyhow!("invalid navigation link"))?;
                let (Some(e), Some(te)) = (p.mesh.edges.get(l.edge), q.mesh.edges.get(l.target_edge)) else { bail!("invalid navigation link") };
                if e[5] != 0 || te[5] != 0 || e[4] & 8 == 0 || !seen.insert(l.edge) {
                    bail!("invalid navigation link");
                }
            }
        }
        let boxes = objects
            .iter()
            .map(|p| {
                let b = &p.mesh.bounds;
                let corners = [(b[0], b[2]), (b[0], b[5]), (b[3], b[2]), (b[3], b[5])];
                let xs = corners.map(|(x, z)| p.c * x - p.s * z + p.x);
                let zs = corners.map(|(x, z)| p.s * x + p.c * z + p.z);
                let mn = |v: [f64; 4]| v.iter().copied().fold(f64::INFINITY, f64::min);
                let mx = |v: [f64; 4]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                [mn(xs) - 1e-2, mn(zs) - 1e-2, mx(xs) + 1e-2, mx(zs) + 1e-2]
            })
            .collect();
        let mut links = vec![];
        for (source, p) in objects.iter().enumerate() {
            for l in &p.links {
                let se = link_edge(p, l.edge);
                let te = link_edge(&objects[l.target], l.target_edge);
                links.push(RegionLink {
                    source,
                    link: *l,
                    min_x: se.min_x.min(te.min_x),
                    max_x: se.max_x.max(te.max_x),
                    min_z: se.min_z.min(te.min_z),
                    max_z: se.max_z.max(te.max_z),
                    se,
                    te,
                });
            }
        }
        links.shrink_to_fit();
        Ok(Clipper { index: BoxIndex::new(boxes), objects, links, memory: Memory::default() })
    }

    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// The heap of (its placements, its broad phase and links); the meshes are shared and not counted.
    pub(crate) fn heap_bytes(&self) -> (usize, usize) {
        let placements = self.objects.capacity() * std::mem::size_of::<Placement>()
            + self
                .objects
                .iter()
                .map(|p| p.terrain_cells.as_ref().map_or(0, |v| v.capacity() * 32) + p.terrain_index.heap_bytes() + p.links.capacity() * std::mem::size_of::<Link>())
                .sum::<usize>();
        (placements, self.index.heap_bytes() + self.links.capacity() * std::mem::size_of::<RegionLink>())
    }

    /// (links, largest mesh cells, largest mesh edges) for diagnostics.
    pub fn stats(&self) -> (usize, usize, usize) {
        let cells = self.objects.iter().map(|p| p.mesh.cells.len()).max().unwrap_or(0);
        let edges = self.objects.iter().map(|p| p.mesh.edges.len()).max().unwrap_or(0);
        let rects = self.objects.iter().map(|p| p.terrain_cells.as_ref().map_or(0, |v| v.len())).max().unwrap_or(0);
        if std::env::var_os("NIX_CLIP_DEBUG").is_some() {
            eprintln!("clipper: largest terrain registration {rects} cells");
        }
        (self.links.len(), cells, edges)
    }
}

/// The clipper together with the product's terrain grids.
pub(crate) struct View<'a> {
    p: &'a Product,
    c: &'a Clipper,
}

#[derive(Default)]
struct ClipState {
    status: u32,
    source_owner: Option<Owner>,
    first_leg: bool,
    source_terrain_retained: bool,
    reached_owner: Option<Owner>,
}

impl<'a> View<'a> {
    fn origin(&self) -> u16 {
        self.p.region
    }

    fn placements(&self, a: &[f64], b: &[f64]) -> Vec<u32> {
        self.c.index.query(rect(a, b))
    }

    fn grid(&self, rx: i32, rz: i32) -> Option<&'a crate::nav::Grid> {
        if !(0..=255).contains(&rx) || !(0..=127).contains(&rz) {
            return None;
        }
        self.p.grids.get(&(rx - sector_x(self.origin()), rz - sector_y(self.origin()))).map(|g| &**g)
    }

    /// clipper.ts cell.
    fn cell(&self, region: u16, x: f64, z: f64) -> Tile {
        let (dx, dz) = ((x / RS).floor(), (z / RS).floor());
        let Some(g) = self.grid(sector_x(region) + dx as i32, sector_y(region) + dz as i32) else { return Tile::Unknown };
        let tx = (((x - dx * RS) / 20.0).floor() as usize).min(95);
        let tz = (((z - dz * RS) / 20.0).floor() as usize).min(95);
        let i = tz * 96 + tx;
        if g.blocked[i] != 0 || g.cells[i] >= g.count {
            Tile::Blocked
        } else {
            Tile::Open
        }
    }

    /// clipper.ts surfaceHeight.
    pub(crate) fn surface_height(&self, pose: &Pose, preferred: Option<Owner>, initialize: bool) -> Option<f64> {
        let (x, y, z) = (pose.x, pose.y, pose.z);
        let (ox, oz) = region_offset(self.origin(), pose.region);
        if let Some(o) = preferred {
            if let Some(p) = self.c.objects.get(o.placement) {
                let q = p.local(&[x + ox, y, z + oz]);
                if let Some(h) = nav_height(&p.mesh, q[0], q[2], q[1], Some(o.cell)) {
                    return Some(h + p.y);
                }
            }
        }
        let (mut h, mut delta) = (None, f64::INFINITY);
        let (dx, dz) = ((x / RS).floor(), (z / RS).floor());
        if let Some(g) = self.grid(sector_x(pose.region) + dx as i32, sector_y(pose.region) + dz as i32) {
            if let Some(heights) = &g.heights {
                let (fx, fz) = ((x - dx * RS) / 20.0, (z - dz * RS) / 20.0);
                let (ix, iz) = (fx.floor(), fz.floor());
                if ix >= 0.0 && iz >= 0.0 && ix < 96.0 && iz < 96.0 {
                    let (ixu, izu) = (ix as usize, iz as usize);
                    let read = |dx: usize, dz: usize| heights[(izu + dz) * 97 + ixu + dx] as f64;
                    let mut v = (read(0, 0) * (1.0 - fx + ix) + read(1, 0) * (fx - ix)) * (1.0 - fz + iz)
                        + (read(0, 1) * (1.0 - fx + ix) + read(1, 1) * (fx - ix)) * (fz - iz);
                    let block = (izu / 16) * 6 + ixu / 16;
                    if let (Some(t), Some(ph)) = (&g.plane_types, &g.plane_heights) {
                        if t[block] & 2 != 0 {
                            v = v.max(ph[block] as f64);
                        }
                    }
                    h = Some(v);
                    delta = (v - y).abs();
                }
            }
        }
        if initialize {
            let at = [x + ox, y, z + oz];
            for i in self.placements(&at, &at) {
                let p = &self.c.objects[i as usize];
                let q = p.local(&at);
                if let Some(l) = nav_height(&p.mesh, q[0], q[2], q[1], None) {
                    if (l + p.y - y).abs() < delta {
                        h = Some(l + p.y);
                        delta = (l + p.y - y).abs();
                    }
                }
            }
        }
        h
    }

    /// topology.ts linkPassages.
    fn link_passages(&self, from: &[f64; 3], to: &[f64; 3], owned_surface: bool) -> Vec<Passage> {
        const PAD: f64 = 1e-6;
        let (dx, dz) = (to[0] - from[0], to[2] - from[2]);
        let (min_x, max_x) = (from[0].min(to[0]) - PAD, from[0].max(to[0]) + PAD);
        let (min_z, max_z) = (from[2].min(to[2]) - PAD, from[2].max(to[2]) + PAD);
        let misses = |a: f64, b: f64, c: f64, d: f64| b < min_x || a > max_x || d < min_z || c > max_z;
        let crossing = |e: &LinkEdge, leaving: bool| -> Option<f64> {
            if misses(e.min_x, e.max_x, e.min_z, e.max_z) {
                return None;
            }
            let (a, b) = (e.a, e.b);
            let (sx, sz) = (b[0] - a[0], b[2] - a[2]);
            let den = dx * sz - dz * sx;
            if den.abs() < 1e-12 {
                return None;
            }
            let t = ((a[0] - from[0]) * sz - (a[2] - from[2]) * sx) / den;
            let u = ((a[0] - from[0]) * dz - (a[2] - from[2]) * dx) / den;
            if !(0.0..=1.0).contains(&t) || !(0.0..=1.0).contains(&u) {
                return None;
            }
            if !owned_surface && (from[1] + (to[1] - from[1]) * t - (a[1] + (b[1] - a[1]) * u)).abs() > 2.0 {
                return None;
            }
            let side = sx * (e.cz - a[2]) - sz * (e.cx - a[0]);
            let approach = sx * (from[2] - a[2]) - sz * (from[0] - a[0]);
            if (approach * side > 0.0) != leaving {
                return None;
            }
            Some(t)
        };
        let mut out = vec![];
        let length = dx.hypot(dz);
        let length3 = (dx * dx + dz * dz + (to[1] - from[1]).powi(2)).sqrt();
        for r in &self.c.links {
            if misses(r.min_x, r.max_x, r.min_z, r.max_z) {
                continue;
            }
            let (p, q) = (&self.c.objects[r.source], &self.c.objects[r.link.target]);
            let (mut a, mut b) = (crossing(&r.se, true), crossing(&r.te, false));
            let inside = |o: &Placement, edge: usize, t: f64| {
                let v = o.local(&[from[0] + dx * t, from[1] + (to[1] - from[1]) * t, from[2] + dz * t]);
                nav_height(&o.mesh, v[0], v[2], v[1], Some(o.mesh.edges[edge][2] as usize)).is_some_and(|h| (h - v[1]).abs() <= 2.0)
            };
            if let (Some(ta), None) = (a, b) {
                if inside(q, r.link.target_edge, ta) {
                    b = a;
                }
            } else if let (None, Some(tb)) = (a, b) {
                if inside(p, r.link.edge, tb) {
                    a = b;
                }
            }
            let (Some(a), Some(b)) = (a, b) else { continue };
            if (a - b).abs() * length3 >= 5.0 {
                continue;
            }
            out.push(Passage {
                source: r.source,
                target: r.link.target,
                edge: r.link.edge,
                target_edge: r.link.target_edge,
                from: (a.min(b) - SEAM / length.max(1e-12)).max(0.0),
                to: (a.max(b) + SEAM / length.max(1e-12)).min(1.0),
            });
        }
        out
    }

    /// topology.ts linkedEntry.
    fn linked_entry(&self, from: &[f64; 3], to: &[f64; 3], spans: &[Span]) -> Result<Option<Transfer>> {
        let mut best: Option<Transfer> = None;
        for span in spans {
            let p = &self.c.objects[span.placement];
            let m = &p.mesh;
            if p.links.is_empty() {
                continue;
            }
            let (a, b) = (p.local(from), p.local(to));
            let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
            for link in &p.links {
                let e = m.edges[link.edge];
                let flags = e[4];
                if flags & 8 == 0 || e[2] as usize != span.cell {
                    continue;
                }
                let (va, vb) = (p.v(e[0]), p.v(e[1]));
                let (ax, az, sx, sz) = (va[0], va[2], vb[0] - va[0], vb[2] - va[2]);
                let den = dx * sz - dz * sx;
                if den.abs() < 1e-12 {
                    continue;
                }
                let t = ((ax - a[0]) * sz - (az - a[2]) * sx) / den;
                let u = ((ax - a[0]) * dz - (az - a[2]) * dx) / den;
                if t <= 0.0 || t > 1.0 || t < span.from - 1e-9 || t > span.to + 1e-9 || u < 0.0 || u > 1.0 || best.as_ref().is_some_and(|b| t >= b.fraction) {
                    continue;
                }
                let (cx, cz) = centroid_thirds(m, span.cell);
                if (sx * (cz - az) - sz * (cx - ax)) * (sx * (a[2] - az) - sz * (a[0] - ax)) <= 0.0 {
                    continue;
                }
                let response = edge_response([cx, cz], [a[0] + dx * t, a[2] + dz * t], [b[0], b[2]], flags, true, 1)?;
                if response.status & 1 != 0 {
                    continue;
                }
                let (x, z) = (response.point[0], response.point[1]);
                let target = &self.c.objects[link.target];
                let cell = target.mesh.edges[link.target_edge][2] as usize;
                let q = target.local(&[p.c * x - p.s * z + p.x, from[1], p.s * x + p.c * z + p.z]);
                let entry = owned_cell_start(&target.mesh, cell, q[0], q[2]);
                let Some(y) = nav_height(&target.mesh, entry[0], entry[1], q[1], Some(cell)) else { continue };
                best = Some(Transfer {
                    fraction: t,
                    owner: Owner { placement: link.target, cell },
                    status: response.status,
                    point: [target.c * entry[0] - target.s * entry[1] + target.x, y + target.y, target.s * entry[0] + target.c * entry[1] + target.z],
                });
            }
        }
        Ok(best)
    }

    /// object-navigation.ts navCrossings.
    fn nav_crossings(&self, pi: usize, from: &[f64; 3], to: &[f64; 3], cuts: &mut Vec<f64>) -> Result<()> {
        let p = &self.c.objects[pi];
        let (a, b, m) = (p.local(from), p.local(to), &p.mesh);
        let bb = &m.bounds;
        if a[0].max(b[0]) < bb[0] || a[0].min(b[0]) > bb[3] || a[2].max(b[2]) < bb[2] || a[2].min(b[2]) > bb[5] {
            return Ok(());
        }
        let (rx, rz) = (b[0] - a[0], b[2] - a[2]);
        for cell in m.cell_index.query(rect(&a, &b)) {
            let c = m.cells[cell as usize];
            for k in 0..3 {
                let (va, vb) = (vert(m, c[k] as usize), vert(m, c[(k + 1) % 3] as usize));
                let (ax, az, sx, sz) = (va[0], va[2], vb[0] - va[0], vb[2] - va[2]);
                let den = rx * sz - rz * sx;
                if den.abs() < 1e-12 {
                    continue;
                }
                let t = ((ax - a[0]) * sz - (az - a[2]) * sx) / den;
                let u = ((ax - a[0]) * rz - (az - a[2]) * rx) / den;
                if t > 0.0 && t < 1.0 && (0.0..=1.0).contains(&u) {
                    if cuts.len() >= 65536 {
                        bail!("navigation chord complexity");
                    }
                    cuts.push(t);
                }
            }
        }
        Ok(())
    }

    /// dungeon-ownership.ts dungeonOwnerPath.
    fn dungeon_owner_path(&self, from: &[f64; 3], to: &[f64; 3], preferred: Option<Owner>) -> Result<OwnerPath> {
        let objects = &self.c.objects;
        if let Some(o) = preferred {
            if objects.get(o.placement).is_none_or(|p| o.cell >= p.mesh.cells.len()) {
                bail!("invalid dungeon owner");
            }
        }
        let from = match preferred {
            Some(o) => owned_placement_start(&objects[o.placement], o.cell, *from),
            None => *from,
        };
        let point = |t: f64| [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t, from[2] + (to[2] - from[2]) * t];
        let contains = |o: Owner, t: f64| {
            let p = &objects[o.placement];
            let q = p.local(&point(t));
            nav_height(&p.mesh, q[0], q[2], q[1], Some(o.cell)).is_some()
        };
        let (mut owner, mut delta) = (None, f64::INFINITY);
        if let Some(o) = preferred {
            if contains(o, 0.0) {
                owner = Some(o);
                delta = 0.0;
            }
        }
        if owner.is_none() {
            let list: Vec<u32> = match preferred {
                Some(o) => vec![o.placement as u32],
                None => self.placements(&from, &from),
            };
            for pl in list {
                let pl = pl as usize;
                let p = &objects[pl];
                let q = p.local(&from);
                let b = &p.mesh.bounds;
                if q[0] < b[0] || q[0] > b[3] || q[2] < b[2] || q[2] > b[5] {
                    continue;
                }
                for cell in p.mesh.cell_index.query(rect(&q, &q)) {
                    if let Some(h) = nav_height(&p.mesh, q[0], q[2], q[1], Some(cell as usize)) {
                        if (h - q[1]).abs() < delta {
                            delta = (h - q[1]).abs();
                            owner = Some(Owner { placement: pl, cell: cell as usize });
                        }
                    }
                }
            }
        }
        let Some(mut owner) = owner.filter(|_| delta <= 2.0) else { return Ok(OwnerPath::default()) };
        let mut cuts = vec![0.0, 1.0];
        let mut spans: Vec<Span> = vec![];
        let passages = self.link_passages(&from, to, true);
        for pl in self.placements(&from, to) {
            self.nav_crossings(pl as usize, &from, to, &mut cuts)?;
        }
        cuts.sort_by(|a, b| a.total_cmp(b));
        for i in 1..cuts.len() {
            let (lo, hi) = (cuts[i - 1], cuts[i]);
            if hi - lo < 1e-8 {
                continue;
            }
            let t = (lo + hi) / 2.0;
            if !contains(owner, t) {
                let p = &objects[owner.placement];
                let cell = p.mesh.cells[owner.cell];
                let mut next = None;
                let local = p.local(&point(t));
                for c in p.mesh.cell_index.query(rect(&local, &local)) {
                    let c = c as usize;
                    if c == owner.cell {
                        continue;
                    }
                    let shared = p.mesh.cells[c].iter().filter(|v| cell.contains(v)).count();
                    let o = Owner { placement: owner.placement, cell: c };
                    if shared >= 2 && contains(o, t) {
                        next = Some(o);
                        break;
                    }
                }
                if next.is_none() {
                    for link in &passages {
                        if link.source != owner.placement || lo > link.to || hi < link.from {
                            continue;
                        }
                        let entry = objects[link.target].mesh.edges[link.target_edge][2] as usize;
                        let o = Owner { placement: link.target, cell: entry };
                        if contains(o, t) {
                            next = Some(o);
                            break;
                        }
                        if t >= link.from && t <= link.to {
                            next = Some(owner);
                            break;
                        }
                    }
                }
                let Some(n) = next else { return Ok(OwnerPath { spans, stop: lo, owner: Some(owner), bridges: vec![] }) };
                owner = n;
            }
            match spans.last_mut() {
                Some(last) if last.placement == owner.placement && last.cell == owner.cell => last.to = hi,
                _ => spans.push(Span { placement: owner.placement, cell: owner.cell, from: lo, to: hi }),
            }
        }
        Ok(OwnerPath { spans, stop: 1.0, owner: Some(owner), bridges: vec![] })
    }

    /// dungeon-ownership.ts terrainOwnerPath.
    fn terrain_owner_path(&self, from: &[f64; 3], to: &[f64; 3], preferred: Option<Owner>, terrain_y: Option<f64>, retained: bool) -> Result<OwnerPath> {
        let objects = &self.c.objects;
        let mut resident = self.dungeon_owner_path(from, to, preferred)?;
        if resident.owner.is_some() && preferred.is_none() && !retained {
            if let (Some(ty), Some(s0)) = (terrain_y, resident.spans.first().copied()) {
                let p = &objects[s0.placement];
                let q = p.local(from);
                if let Some(h) = nav_height(&p.mesh, q[0], q[2], q[1], Some(s0.cell)) {
                    if (ty - from[1]).abs() <= (h + p.y - from[1]).abs() {
                        resident = OwnerPath::default();
                    }
                }
            }
        }
        if resident.owner.is_some() {
            return Ok(resident);
        }
        let (mut entry, mut fraction, mut entry_visit) = (None, f64::INFINITY, f64::INFINITY);
        for pl in self.placements(from, to) {
            let pl = pl as usize;
            let p = &objects[pl];
            let visit = terrain_visit(p, from, to);
            if visit == f64::INFINITY || visit > entry_visit {
                continue;
            }
            let (a, b, m) = (p.local(from), p.local(to), &p.mesh);
            let bb = &m.bounds;
            if a[0].max(b[0]) < bb[0] || a[0].min(b[0]) > bb[3] || a[2].max(b[2]) < bb[2] || a[2].min(b[2]) > bb[5] {
                continue;
            }
            let (rx, rz) = (b[0] - a[0], b[2] - a[2]);
            for ei in m.edge_index.query(rect(&a, &b)) {
                let e = m.edges[ei as usize];
                if e[5] != 0 || e[4] & 0x11 != 0 {
                    continue;
                }
                let (va, vb) = (vert(m, e[0] as usize), vert(m, e[1] as usize));
                let (ax, az, sx, sz) = (va[0], va[2], vb[0] - va[0], vb[2] - va[2]);
                let den = rx * sz - rz * sx;
                if den.abs() < 1e-12 {
                    continue;
                }
                let t = ((ax - a[0]) * sz - (az - a[2]) * sx) / den;
                let u = ((ax - a[0]) * rz - (az - a[2]) * rx) / den;
                if t < 0.0 || t < visit - 1e-9 || t >= 1.0 || u < 0.0 || u > 1.0 {
                    continue;
                }
                if visit == entry_visit && t >= fraction {
                    continue;
                }
                let cell = e[2] as usize;
                let (cx, cz) = centroid_thirds(m, cell);
                let side = sx * (cz - az) - sz * (cx - ax);
                let start = sx * (a[2] - az) - sz * (a[0] - ax);
                if start * side > 0.0 {
                    continue;
                }
                entry = Some(Owner { placement: pl, cell });
                fraction = t;
                entry_visit = visit;
            }
        }
        let Some(entry) = entry else { return Ok(resident) };
        let t = (fraction + 1e-7).min(1.0);
        let mut start = [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t, from[2] + (to[2] - from[2]) * t];
        let p = &objects[entry.placement];
        let q = p.local(&start);
        let Some(h) = nav_height(&p.mesh, q[0], q[2], q[1], Some(entry.cell)) else { return Ok(resident) };
        start[1] = h + p.y;
        let path = self.dungeon_owner_path(&start, to, Some(entry))?;
        Ok(OwnerPath {
            bridges: vec![(entry_visit, fraction)],
            owner: path.owner,
            stop: t + (1.0 - t) * path.stop,
            spans: path
                .spans
                .iter()
                .enumerate()
                .map(|(i, s)| Span { from: if i == 0 { fraction } else { t + (1.0 - t) * s.from }, to: t + (1.0 - t) * s.to, ..*s })
                .collect(),
        })
    }

    /// object-navigation.ts navContactDetail.
    #[allow(clippy::too_many_arguments)]
    fn contact_detail(&self, pi: usize, from: &[f64; 3], to: &[f64; 3], passages: &[Passage], slide: bool, exits: bool, ownership: Option<&[Span]>) -> Result<Option<Contact>> {
        let p = &self.c.objects[pi];
        let (a, b, m) = (p.local(from), p.local(to), &p.mesh);
        let bb = &m.bounds;
        if a[0].max(b[0]) < bb[0]
            || a[0].min(b[0]) > bb[3]
            || a[2].max(b[2]) < bb[2]
            || a[2].min(b[2]) > bb[5]
            || ownership.is_none() && p.terrain_cells.is_none() && (a[1].max(b[1]) < bb[1] - 2.0 || a[1].min(b[1]) > bb[4] + 2.0)
        {
            return Ok(None);
        }
        let visit = if ownership.is_some() { 0.0 } else { terrain_visit(p, from, to) };
        if visit == f64::INFINITY {
            return Ok(None);
        }
        let (rx, rz) = (b[0] - a[0], b[2] - a[2]);
        let (mut best, mut edge, mut owner) = (f64::INFINITY, usize::MAX, 0u32);
        let terrain = p.terrain_cells.is_some();
        for i in m.edge_index.query(rect(&a, &b)) {
            let i = i as usize;
            let e = m.edges[i];
            let (src, flags, outline) = (e[2], e[4], e[5] == 0);
            if ownership.is_none() && terrain && (!outline || flags & 0x10 != 0) {
                continue;
            }
            if if outline { flags == 0 && !exits } else { flags & 3 == 0 } {
                continue;
            }
            let (va, vb) = (vert(m, e[0] as usize), vert(m, e[1] as usize));
            let (ax, az, sx, sz) = (va[0], va[2], vb[0] - va[0], vb[2] - va[2]);
            let den = rx * sz - rz * sx;
            if den.abs() < 1e-12 {
                continue;
            }
            let t = ((ax - a[0]) * sz - (az - a[2]) * sx) / den;
            let u = ((ax - a[0]) * rz - (az - a[2]) * rx) / den;
            if t <= 0.0 || t > 1.0 || t >= best || u < 0.0 || u > 1.0 {
                continue;
            }
            if ownership.is_none() && terrain && t < visit - 1e-9 {
                continue;
            }
            if ownership.is_none() && !terrain && (a[1] + (b[1] - a[1]) * t - (va[1] + (vb[1] - va[1]) * u)).abs() > 2.0 {
                continue;
            }
            let (cx, cz) = centroid_thirds(m, src as usize);
            let side = sx * (cz - az) - sz * (cx - ax);
            let start = sx * (a[2] - az) - sz * (a[0] - ax);
            let approach = if start != 0.0 && !start.is_nan() { start } else { -(sx * (b[2] - az) - sz * (b[0] - ax)) };
            let into = approach * side > 0.0;
            if let Some(own) = ownership {
                let want = if into { src } else { e[3] } as usize;
                if !own.iter().any(|s| s.cell == want && t >= s.from - 1e-8 && t <= s.to + 1e-8) {
                    continue;
                }
            }
            if outline && exits && flags == 0 && !into {
                continue;
            }
            if outline && flags & 8 != 0 && passages.iter().any(|l| (l.source == pi && l.edge == i) || (l.target == pi && l.target_edge == i)) {
                continue;
            }
            if (outline && exits && into) || (outline && (flags & 8 != 0 || flags & 3 == 0)) || (if into { flags & 2 } else { flags & 1 }) != 0 {
                best = t;
                edge = i;
                owner = if into { src } else { e[3] };
            }
        }
        if edge == usize::MAX {
            return Ok(None);
        }
        let e = m.edges[edge];
        let (va, vb) = (vert(m, e[0] as usize), vert(m, e[1] as usize));
        let (x0, z0) = (fr(a[0]), fr(a[2]));
        let (dx, dz) = (fr(fr(b[0]) - x0), fr(fr(b[2]) - z0));
        let (ex, ez) = (fr(vb[0] - va[0]), fr(vb[2] - va[2]));
        let (nx, nz) = (fr(x0 - va[0]), fr(z0 - va[2]));
        let t = fr(fr(ex * nz - ez * nx) / fr(ez * dx - ex * dz));
        let hit = [fr(x0 + dx * t), fr(z0 + dz * t)];
        if owner == NONE_CELL {
            if e[4] & 1 == 0 {
                return Ok(Some(Contact { fraction: best, point: None, visit, status: 1 }));
            }
            let origin = if visit > 0.0 { [fr(a[0] + (b[0] - a[0]) * visit), fr(a[2] + (b[2] - a[2]) * visit)] } else { [x0, z0] };
            let q = outside_edge_start(origin, hit, [va[0], va[2]], [vb[0], vb[2]], m.directions[e[0] as usize], m.directions[e[1] as usize]);
            return Ok(Some(Contact {
                fraction: best,
                point: Some([fr(p.c * q[0] - p.s * q[1] + p.x), fr(a[1] + p.y), fr(p.s * q[0] + p.c * q[1] + p.z)]),
                visit,
                status: 1,
            }));
        }
        let (mut cx, mut cz) = (0.0, 0.0);
        for k in 0..3 {
            let v = vert(m, m.cells[owner as usize][k] as usize);
            cx += v[0];
            cz += v[2];
        }
        let reflection = exits && e[5] == 0 && e[4] & 0x1a == 0;
        let center = [fr(cx / 3.0), fr(cz / 3.0)];
        let adjusted = if reflection { edge_response(center, hit, [b[0], b[2]], e[4], true, 1)?.point } else { cell_entry(center, hit) };
        let local = [adjusted[0], fr(nav_height(m, adjusted[0], adjusted[1], a[1], Some(owner as usize)).unwrap_or(a[1])), adjusted[1]];
        // The slide normal is computed for parity; nothing asks for it.
        let _normal = (slide && !reflection).then(|| slide_normal(va, vb, [fr(from[0]), fr(from[1]), fr(from[2])], [fr(b[0]), fr(b[1]), fr(b[2])]));
        Ok(Some(Contact {
            status: if reflection { 0x10 } else { 1 },
            fraction: best,
            point: Some([fr(p.c * local[0] - p.s * local[2] + p.x), fr(local[1] + p.y), fr(p.s * local[0] + p.c * local[2] + p.z)]),
            visit,
        }))
    }

    /// clipper.ts canonicalPose.
    fn canonical(&self, p: Pose) -> Option<Pose> {
        let (dx, dz) = ((p.x / RS).floor(), (p.z / RS).floor());
        let (rx, rz) = (sector_x(p.region) + dx as i32, sector_y(p.region) + dz as i32);
        if !(0..=255).contains(&rx) || !(0..=127).contains(&rz) {
            return None;
        }
        Some(Pose { region: (rx | (rz << 8)) as u16, x: p.x - dx * RS, y: p.y, z: p.z - dz * RS })
    }

    /// clipper.ts clip's segment: one leg in `from`'s sector frame.
    fn segment(&self, st: &mut ClipState, mut from: Pose, mut to: Pose, slide: bool) -> Result<Option<Pose>> {
        st.status = 0;
        st.reached_owner = None;
        let objects = &self.c.objects;
        let (tx, tz) = region_offset(from.region, to.region);
        to = Pose { region: from.region, x: to.x + tx, z: to.z + tz, ..to };
        let (ox, oz) = region_offset(self.origin(), from.region);
        // An unretained start takes native FindNavCell's surface: the nearest by |deltaY|, terrain winning ties.
        if st.first_leg && st.source_owner.is_none() && !st.source_terrain_retained {
            let point = [from.x + ox, from.y, from.z + oz];
            let resident = self.dungeon_owner_path(&point, &point, None)?.owner;
            let deck_y = resident.and_then(|r| self.surface_height(&from, Some(r), true));
            let terrain_y = self.surface_height(&from, None, false);
            st.source_owner = match (resident, deck_y, terrain_y) {
                (Some(_), Some(d), Some(t)) if (t - from.y).abs() <= (d - from.y).abs() => None,
                _ => resident,
            };
        }
        st.first_leg = false;
        if let Some(r) = st.source_owner {
            if let Some(pl) = objects.get(r.placement) {
                let s = owned_placement_start(pl, r.cell, [from.x + ox, from.y, from.z + oz]);
                from.x = s[0] - ox;
                from.z = s[2] - oz;
            }
        }
        let deck = |x: f64, z: f64, y: f64| {
            let at = [x + ox, y, z + oz];
            self.placements(&at, &at).into_iter().any(|i| {
                let p = &objects[i as usize];
                let q = p.local(&at);
                nav_height(&p.mesh, q[0], q[2], q[1], None).is_some_and(|h| (h - q[1]).abs() <= 2.0)
            })
        };
        let from_point = [from.x + ox, from.y, from.z + oz];
        let to_point = [to.x + ox, to.y, to.z + oz];
        let start_terrain_y = if st.source_owner.is_none() && !st.source_terrain_retained { self.surface_height(&from, None, false) } else { None };
        let candidate = self.terrain_owner_path(&from_point, &to_point, st.source_owner, start_terrain_y, st.source_terrain_retained)?;
        let owner_path = candidate.owner.is_some().then_some(candidate);
        if self.cell(from.region, from.x, from.z) != Tile::Open && !owner_path.as_ref().is_some_and(|o| o.spans.iter().any(|s| s.from == 0.0)) && !deck(from.x, from.z, from.y) {
            return Ok(None);
        }
        let passages = self.link_passages(&from_point, &to_point, owner_path.is_some());
        let mut transfer = match &owner_path {
            Some(o) => self.linked_entry(&from_point, &to_point, &o.spans)?,
            None => None,
        };
        let (mut contact, mut contact_key, mut retained_fraction) = (f64::INFINITY, f64::INFINITY, 1.0);
        let mut response: Option<Contact> = None;
        let spans: &[Span] = owner_path.as_ref().map(|o| o.spans.as_slice()).unwrap_or(&[]);
        let terrain_parts = terrain_intervals(spans);
        let within = |v: f64| terrain_parts.iter().any(|&(lo, hi)| v >= lo - 1e-8 && v <= hi + 1e-8);
        // Objects off the chord's box cannot meet it: every test below needs an edge crossing.
        for pi in self.placements(&from_point, &to_point) {
            let pi = pi as usize;
            let object_spans: Option<Vec<Span>> = owner_path.as_ref().map(|o| o.spans.iter().filter(|s| s.placement == pi).copied().collect());
            let terrain = if terrain_parts.is_empty() { None } else { self.contact_detail(pi, &from_point, &to_point, &passages, slide, true, None)? };
            if let Some(t) = &terrain {
                if within(t.visit) && within(t.fraction) && (t.visit < contact_key || t.visit == contact_key && t.fraction < contact) {
                    contact = t.fraction;
                    contact_key = t.visit;
                    response = Some(t.clone());
                }
            }
            // Without an owner path the edge test is the terrain test itself (same arguments); an
            // empty ownership admits no edge at all.
            let edge = match object_spans.as_deref() {
                None => terrain,
                Some([]) => None,
                Some(own) => self.contact_detail(pi, &from_point, &to_point, &passages, slide, true, Some(own))?,
            };
            let owned = match &owner_path {
                None => true,
                Some(o) => o.spans.iter().any(|s| s.placement == pi && edge.as_ref().is_some_and(|e| e.fraction >= s.from - 1e-8 && e.fraction <= s.to + 1e-8)),
            };
            if let Some(e) = edge {
                if owned && e.fraction < contact_key {
                    contact = e.fraction;
                    contact_key = e.fraction;
                    response = Some(e);
                }
            }
            // navObstacleContact: outdoor placements carry no obstacles.
        }
        if transfer.as_ref().is_some_and(|t| contact < t.fraction - 1e-9) {
            transfer = None;
        }
        if let Some(tr) = &transfer {
            st.status = tr.status;
            retained_fraction = tr.fraction;
            contact_key = tr.fraction;
            to = Pose { x: tr.point[0] - ox, y: tr.point[1], z: tr.point[2] - oz, ..to };
            st.reached_owner = Some(tr.owner);
        } else if let Some(pt) = response.as_ref().and_then(|r| r.point) {
            st.status = response.as_ref().unwrap().status;
            retained_fraction = contact;
            to = Pose { x: pt[0] - ox, y: pt[1], z: pt[2] - oz, ..to };
        } else if contact <= 1.0 {
            st.status |= 1;
            let t = (contact - 0.01 / (to.x - from.x).abs().max((to.z - from.z).abs()).max(0.01)).max(0.0);
            retained_fraction = t;
            to = Pose { x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t, z: from.z + (to.z - from.z) * t, ..to };
        }
        if transfer.is_none() {
            let resolved = match &owner_path {
                Some(_) => Some(self.terrain_owner_path(&[from.x + ox, from.y, from.z + oz], &[to.x + ox, to.y, to.z + oz], st.source_owner, None, false)?),
                None => None,
            };
            let reached = if st.status & 0x10 != 0 { None } else { resolved.as_ref().filter(|r| r.stop == 1.0).and_then(|r| r.owner) };
            st.reached_owner = reached;
            to.y = self.surface_height(&to, reached, false).unwrap_or(to.y);
        }
        // The terrain tiles the chord crosses (the authority's clipChord).
        let (dx, dz) = (to.x - from.x, to.z - from.z);
        let (mut x, mut z) = ((from.x / 20.0).floor(), (from.z / 20.0).floor());
        let (sx, sz) = (dx.signum() * (dx != 0.0) as i32 as f64, dz.signum() * (dz != 0.0) as i32 as f64);
        let tx = if dx != 0.0 { 20.0 / dx.abs() } else { f64::INFINITY };
        let tz = if dz != 0.0 { 20.0 / dz.abs() } else { f64::INFINITY };
        let mut mx = if dx != 0.0 { ((if sx > 0.0 { (x + 1.0) * 20.0 } else { x * 20.0 }) - from.x) / dx } else { f64::INFINITY };
        let mut mz = if dz != 0.0 { ((if sz > 0.0 { (z + 1.0) * 20.0 } else { z * 20.0 }) - from.z) / dz } else { f64::INFINITY };
        for _ in 0..256 {
            let t = mx.min(mz);
            if t > 1.0 {
                return Ok(self.canonical(to));
            }
            let (cross_x, cross_z) = (mx <= mz, mz <= mx);
            let a = if cross_x { self.cell(from.region, (x + sx + 0.5) * 20.0, (z + 0.5) * 20.0) } else { Tile::Open };
            let b = if cross_z && !cross_x { self.cell(from.region, (x + 0.5) * 20.0, (z + sz + 0.5) * 20.0) } else { Tile::Open };
            let c = if cross_x && cross_z { self.cell(from.region, (x + sx + 0.5) * 20.0, (z + sz + 0.5) * 20.0) } else { Tile::Open };
            if a == Tile::Unknown || b == Tile::Unknown || c == Tile::Unknown {
                return Ok(None);
            }
            let original = t * retained_fraction;
            let blocked = a == Tile::Blocked || b == Tile::Blocked || c == Tile::Blocked;
            if blocked
                && !spans.iter().any(|s| original >= s.from - 1e-9 && original <= s.to + 1e-9)
                && !owner_path.as_ref().is_some_and(|o| o.bridges.iter().any(|&(lo, hi)| original >= lo - 1e-9 && original <= hi + 1e-9))
                && !(contact_key <= original)
            {
                st.status |= 1;
                let rest = (t - 0.01 / dx.abs().max(dz.abs())).max(0.0);
                let mut point = Pose { x: from.x + dx * rest, y: from.y + (to.y - from.y) * rest, z: from.z + dz * rest, ..from };
                point.y = self.surface_height(&point, None, false).unwrap_or(point.y);
                return Ok(self.canonical(point));
            }
            if cross_x {
                x += sx;
                mx += tx;
            }
            if cross_z {
                z += sz;
                mz += tz;
            }
        }
        Ok(None)
    }

    /// clipper.ts clip: the pose the move from `from` to `to` rests at, or None when refused.
    pub(crate) fn clip(&self, from: Pose, to: Pose, slide: bool) -> Option<Pose> {
        if (from.region | to.region) & 0x8000 != 0 {
            return None;
        }
        if from == to {
            return Some(from);
        }
        // region-move.ts regionMoveAllowed / regionMoveDestination / regionMoveContinuation.
        let destination = |region: u16| {
            let (ox, oz) = region_offset(region, to.region);
            Pose { region, x: fr(to.x + ox), z: fr(to.z + oz), ..to }
        };
        let first = destination(from.region);
        if first.x - from.x > RS || first.z - from.z > RS {
            return None;
        }
        let mut st = ClipState { first_leg: true, ..Default::default() };
        let mut start = from;
        for calls in 1..=6 {
            let target = destination(start.region);
            let point = self.segment(&mut st, start, target, slide).unwrap_or(None);
            let status = if point.is_some() { st.status } else { 0x10000000 };
            let Some(p) = point else { return None };
            if status & 0x10000001 != 0 || status & 0x14 == 0 {
                return Some(p);
            }
            let (dx, dy, dz) = (fr(target.x - start.x), fr(target.y - start.y), fr(target.z - start.z));
            if fr(dy * dy + dx * dx + dz * dz) < 25.0 {
                return Some(p);
            }
            if calls >= 6 {
                return None;
            }
            st.source_owner = st.reached_owner;
            st.source_terrain_retained = st.reached_owner.is_none();
            start = p;
        }
        None
    }
}

/// clipper.ts terrainIntervals: [0, 1] minus the object-owned spans.
fn terrain_intervals(spans: &[Span]) -> Vec<(f64, f64)> {
    let mut sorted: Vec<Span> = spans.to_vec();
    sorted.sort_by(|a, b| a.from.total_cmp(&b.from));
    let (mut out, mut at) = (vec![], 0.0f64);
    for s in sorted {
        if s.from > at {
            out.push((at, s.from));
        }
        at = at.max(s.to);
    }
    if at < 1.0 {
        out.push((at, 1.0));
    }
    out
}

// ───────────────────────────── the window's side ─────────────────────────────

impl Product {
    pub(crate) fn view(&self) -> Option<View<'_>> {
        self.clip.as_ref().map(|c| View { p: self, c })
    }

    pub(crate) fn local64(&self, p: &Pose) -> (f64, f64) {
        let (ox, oz) = region_offset(self.region, p.region);
        (p.x + ox, p.z + oz)
    }

    /// `pose` in f64.
    pub(crate) fn pose64(&self, x: f64, z: f64, y: f64) -> Pose {
        let (sx, sz) = ((x / RS).floor(), (z / RS).floor());
        let rx = sector_x(self.region) + sx as i32;
        let rz = sector_y(self.region) + sz as i32;
        Pose { region: ((rx & 0xff) | ((rz & 0x7f) << 8)) as u16, x: x - sx * RS, y, z: z - sz * RS }
    }

    /// The clipper's rest pose for one move (clipper.ts clip with slide off), None when refused.
    pub fn clip_pose(&self, from: &Pos, to: &Pos) -> Option<Pos> {
        self.view()?.clip(Pose::of(from), Pose::of(to), false).map(|p| p.pos())
    }

    /// The surface height under a pose: the terrain and the nearest object floor by |deltaY|
    /// (clipper.ts surface without a cursor). None without clipper or heights.
    pub fn surface_y(&self, p: &Pos) -> Option<f32> {
        self.view()?.surface_height(&Pose::of(p), None, true).map(|y| y as f32)
    }

    /// The terrain height alone under a pose.
    pub fn terrain_y(&self, p: &Pos) -> Option<f32> {
        self.view()?.surface_height(&Pose::of(p), None, false).map(|y| y as f32)
    }

    /// The object floors (heights) under a point, highest first.
    pub fn floors_y(&self, p: &Pos) -> Vec<f32> {
        let Some(v) = self.view() else { return vec![] };
        let (x, z) = self.local64(&Pose::of(p));
        let at = [x, 0.0, z];
        let mut out = vec![];
        for i in v.placements(&at, &at) {
            let pl = &v.c.objects[i as usize];
            let q = pl.local(&at);
            for c in pl.mesh.cell_index.query(rect(&q, &q)) {
                if let Some(h) = nav_height(&pl.mesh, q[0], q[2], 0.0, Some(c as usize)) {
                    out.push((h + pl.y) as f32);
                }
            }
        }
        out.sort_by(|a, b| b.total_cmp(a));
        out.dedup();
        out
    }
}
