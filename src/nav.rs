//! Outdoor navigation: the region collision product (client worker navigation.ts resolve) and the
//! flat-grid planner.
//!
//! The server walks a straight line and stops at the first blocking contact; it never routes. So
//! the client plans: a 3x3-region window of 20-unit tiles (blocked tiles and terrain cells) plus
//! object walls (object nav-mesh outlines), a search over the tiles, and chords of at most 600
//! units that pass the same terrain and wall checks.
//!
//! The same load also installs the client's clipper (clip.rs: exact terrain/object floor contact,
//! bridges, decks, town objects whose floors sit over blocked terrain); `plan`
//! (route_search.rs) uses both. Not ported: dungeons.
//!
//! Parts (the navigation data's decoding and walls) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::{
    collections::{BinaryHeap, HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::Deserialize;

use crate::{assets::Assets, route_search, wire::Pos};

pub const SECTOR: f32 = 1920.0;
const TILE: f32 = 20.0;
const TILES: usize = 96;
const BUCKET: f32 = 80.0;
const DUNGEON: u16 = 0x8000;
// ───────────────────────────── wire shapes ─────────────────────────────

#[derive(Deserialize)]
struct Catalog {
    #[serde(rename = "regionsById")]
    regions_by_id: HashMap<String, Vec<CatalogRow>>,
}

#[derive(Deserialize, Clone)]
struct CatalogRow {
    area: String,
    #[serde(rename = "bundlePublicPath")]
    bundle: String,
}

#[derive(Deserialize)]
struct Bundle {
    source: BundleSource,
    navmesh: NavMeshWire,
    objects: Option<BundleObjects>,
}

#[derive(Deserialize)]
struct BundleSource {
    #[serde(rename = "sectorX")]
    sector_x: i32,
    #[serde(rename = "sectorY")]
    sector_y: i32,
}

#[derive(Deserialize)]
struct BundleObjects {
    #[serde(rename = "resourceIndexPublicPath")]
    resource_index: Option<String>,
    resources: Option<Resources>,
}

#[derive(Deserialize)]
struct NavMeshWire {
    #[serde(rename = "tileSize")]
    tile_size: u32,
    #[serde(rename = "tilesPerAxis")]
    tiles_per_axis: u32,
    regions: Vec<RegionRow>,
}

#[derive(Deserialize)]
struct RegionRow {
    dx: i32,
    dz: i32,
    #[serde(rename = "blockedTiles")]
    blocked_tiles: String,
    #[serde(rename = "tileCellIds")]
    tile_cell_ids: String,
    #[serde(rename = "heightMap")]
    height_map: Option<String>,
    #[serde(rename = "planeType")]
    plane_type: Option<String>,
    #[serde(rename = "planeHeight")]
    plane_height: Option<String>,
    cells: CellsWire,
    #[serde(default)]
    objects: Vec<ObjectWire>,
}

#[derive(Deserialize)]
struct CellsWire {
    count: u32,
    #[serde(rename = "minX")]
    min_x: Option<String>,
    #[serde(rename = "minZ")]
    min_z: Option<String>,
    #[serde(rename = "maxX")]
    max_x: Option<String>,
    #[serde(rename = "maxZ")]
    max_z: Option<String>,
    #[serde(rename = "objectIndexOffsets")]
    object_index_offsets: Option<String>,
    #[serde(rename = "objectIndices")]
    object_indices: Option<String>,
}

#[derive(Deserialize)]
struct ObjectWire {
    #[serde(rename = "assetId")]
    asset_id: u32,
    x: f64,
    y: Option<f64>,
    z: f64,
    yaw: f64,
    #[serde(rename = "linkEdgeCount", default)]
    link_edge_count: u32,
    #[serde(rename = "linkEdges")]
    link_edges: Option<String>,
}

#[derive(Deserialize)]
struct Resources {
    bsr: Vec<BsrRow>,
    meshes: Option<Vec<MeshWire>>,
    #[serde(rename = "meshFiles")]
    mesh_files: Option<Vec<MeshFile>>,
}

#[derive(Deserialize)]
struct BsrRow {
    #[serde(rename = "objectId")]
    object_id: u32,
    #[serde(rename = "primaryMeshPath")]
    primary_mesh_path: Option<String>,
}

#[derive(Deserialize)]
struct MeshFile {
    #[serde(rename = "sourcePath")]
    source_path: String,
    #[serde(rename = "publicPath")]
    public_path: String,
}

#[derive(Deserialize)]
struct MeshFileBody {
    mesh: MeshWire,
}

#[derive(Deserialize)]
struct MeshWire {
    #[serde(rename = "sourcePath", default)]
    source_path: String,
    #[serde(rename = "byteLength")]
    byte_length: u32,
    #[serde(rename = "headerOffsets", default)]
    header_offsets: Vec<u32>,
    #[serde(rename = "nativePayloads", default)]
    native_payloads: Vec<PayloadWire>,
}

#[derive(Deserialize)]
struct PayloadWire {
    kind: String,
    #[serde(rename = "byteOffset")]
    byte_offset: u32,
    #[serde(rename = "byteLength")]
    byte_length: u32,
    #[serde(rename = "rawBase64")]
    raw_base64: String,
}

// ───────────────────────────── object nav meshes ─────────────────────────────

/// object-navigation.ts objectNavigation: the parts the flat planner and the clipper use (event
/// tables and the outline grid are dungeon/index-only and not kept).
#[derive(Debug, Default)]
pub struct Mesh {
    /// x, y, z per vertex (object space).
    pub(crate) verts: Vec<[f32; 3]>,
    /// The BMS vertex direction byte (vertex-direction.ts).
    pub(crate) directions: Vec<u8>,
    pub(crate) cells: Vec<[u16; 3]>,
    /// a, b, src cell, dst cell, flags, group (0 outline, 1 internal).
    pub(crate) edges: Vec<[u32; 6]>,
    /// min x, y, z, max x, y, z over the vertices.
    pub(crate) bounds: [f64; 6],
    pub(crate) pass_through: bool,
    /// Broad phase over cell and edge boxes in object space (spatial-index.ts).
    pub(crate) cell_index: crate::clip::BoxIndex,
    pub(crate) edge_index: crate::clip::BoxIndex,
}

const NAV_KNOWN_FLAGS: u32 = 7;

fn decode_mesh(w: &MeshWire) -> Result<Option<Mesh>> {
    let o = &w.header_offsets;
    let Some(&off7) = o.get(7).filter(|v| **v != 0) else { return Ok(None) };
    let flags = o.get(11).copied().unwrap_or(0) & NAV_KNOWN_FLAGS;
    let p = w
        .native_payloads
        .iter()
        .find(|p| p.kind == "bms-offset7-post-payload-tail" && p.byte_offset == off7)
        .ok_or_else(|| anyhow!("missing object navigation payload"))?;
    let raw = B64.decode(&p.raw_base64)?;
    if raw.len() != p.byte_length as usize {
        bail!("object navigation byte length");
    }
    let end = o.iter().enumerate().filter(|(i, n)| *i != 11 && **n > off7).map(|(_, n)| *n).chain([w.byte_length]).min().unwrap();
    let size = (end - off7) as usize;
    if size > raw.len() {
        bail!("object navigation section bounds");
    }
    let mut r = crate::wire::Rd::new(&raw[..size]);
    let n = r.u32()? as usize;
    if n > 65536 {
        bail!("vertex budget");
    }
    let mut verts = Vec::with_capacity(n);
    let mut directions = Vec::with_capacity(n);
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for _ in 0..n {
        let v = [r.f32()?, r.f32()?, r.f32()?];
        for k in 0..3 {
            bounds[k] = bounds[k].min(v[k] as f64);
            bounds[k + 3] = bounds[k + 3].max(v[k] as f64);
        }
        directions.push(r.u8()?);
        verts.push(v);
    }
    let nc = r.u32()? as usize;
    if nc > 65536 {
        bail!("cell budget");
    }
    let mut cells = Vec::with_capacity(nc);
    for _ in 0..nc {
        let c = [r.u16()?, r.u16()?, r.u16()?];
        if c.iter().any(|v| *v as usize >= n) {
            bail!("invalid nav cell vertex");
        }
        cells.push(c);
        r.u16()?;
        if flags & 2 != 0 {
            r.u8()?;
        }
    }
    let mut edges = vec![];
    for group in 0..2u32 {
        let ne = r.u32()? as usize;
        if ne > nc * 3 {
            bail!("edge budget");
        }
        for _ in 0..ne {
            let (a, b, src, dst, f) = (r.u16()? as u32, r.u16()? as u32, r.u16()? as u32, r.u16()? as u32, r.u8()? as u32);
            if flags & 1 != 0 {
                r.u8()?;
            }
            if a as usize >= n || b as usize >= n || src as usize >= nc || (dst != 65535 && dst as usize >= nc) {
                bail!("invalid nav edge reference");
            }
            edges.push([a, b, src, dst, f, group]);
        }
    }
    let mut names = vec![];
    if flags & 4 != 0 {
        let nn = r.u32()?;
        for _ in 0..nn {
            let len = r.u32()? as usize;
            names.push(String::from_utf8_lossy(r.take(len)?).to_string());
        }
    }
    if n == 0 || nc == 0 {
        return Ok(None);
    }
    let pass_through = nc == 2 && names.len() == 1 && (names[0] == "event" || names[0] == "EVENT");
    let (cell_index, edge_index) = crate::clip::mesh_indices(&verts, &cells, &edges);
    Ok(Some(Mesh { verts, directions, cells, edges, bounds, pass_through, cell_index, edge_index }))
}

// ───────────────────────────── the product ─────────────────────────────

pub(crate) struct Grid {
    pub(crate) blocked: Vec<u8>,
    pub(crate) cells: Vec<u32>,
    pub(crate) count: u32,
    /// Clipper-only columns (clipper.ts install): 97x97 vertex heights, 6x6 plane type/height.
    pub(crate) heights: Option<Vec<f32>>,
    pub(crate) plane_types: Option<Vec<u8>>,
    pub(crate) plane_heights: Option<Vec<f32>>,
}

impl Grid {
    /// The same columns, bit for bit (heights compared by their bits: a window's answers do not
    /// change for sharing another's grid).
    fn same(&self, o: &Grid) -> bool {
        let bits = |a: &Option<Vec<f32>>, b: &Option<Vec<f32>>| match (a, b) {
            (Some(a), Some(b)) => a.iter().map(|f| f.to_bits()).eq(b.iter().map(|f| f.to_bits())),
            (None, None) => true,
            _ => false,
        };
        self.count == o.count
            && self.blocked == o.blocked
            && self.cells == o.cells
            && self.plane_types == o.plane_types
            && bits(&self.heights, &o.heights)
            && bits(&self.plane_heights, &o.plane_heights)
    }

    /// The heap its columns hold.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.blocked.capacity()
            + self.cells.capacity() * 4
            + self.heights.as_ref().map_or(0, |v| v.capacity() * 4)
            + self.plane_types.as_ref().map_or(0, |v| v.capacity())
            + self.plane_heights.as_ref().map_or(0, |v| v.capacity() * 4)
    }
}

/// An estimate of the heap one window holds, by part (from the lengths and capacities of what it
/// keeps; hash tables counted at their capacity plus a control byte a slot). The object meshes are
/// shared by every window (nav's mesh cache) and not counted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WindowBytes {
    /// The 3x3 regions' tile and height grids.
    pub grids: usize,
    pub walls: usize,
    pub buckets: usize,
    /// The clipper's placed objects (with their terrain registrations and broad phases).
    pub placements: usize,
    /// The clipper's placement broad phase and its region links.
    pub clip_index: usize,
    /// What the searches remember: moves, failures, the graph, graph moves that did not walk.
    pub moves: usize,
    pub failures: usize,
    pub graph: usize,
}

impl WindowBytes {
    pub fn total(&self) -> usize {
        self.grids + self.walls + self.buckets + self.placements + self.clip_index + self.moves + self.failures + self.graph
    }
}

/// A hash table's heap at its capacity (entries plus a control byte each).
pub(crate) fn table_bytes<K, V>(m: &HashMap<K, V>) -> usize {
    m.capacity() * (std::mem::size_of::<(K, V)>() + 1)
}

fn f32s(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

/// clipper.ts install: the optional height and plane columns of one region (an error disables
/// the clipper, never the flat planner).
fn clip_columns(row: &RegionRow) -> Result<(Option<Vec<f32>>, Option<Vec<u8>>, Option<Vec<f32>>)> {
    if row.plane_type.is_some() != row.plane_height.is_some() {
        bail!("incomplete navigation plane");
    }
    let plane_types = row.plane_type.as_deref().map(|s| grid_bytes(s, 36)).transpose()?;
    let plane_heights = row.plane_height.as_deref().map(|s| grid_bytes(s, 36 * 4).map(|b| f32s(&b))).transpose()?;
    if plane_heights.as_ref().is_some_and(|h| h.iter().any(|v| !v.is_finite())) {
        bail!("invalid navigation plane height");
    }
    let heights = row.height_map.as_deref().filter(|s| !s.is_empty()).map(|s| grid_bytes(s, 97 * 97 * 4).map(|b| f32s(&b))).transpose()?;
    if heights.as_ref().is_some_and(|h| h.iter().any(|v| !v.is_finite())) {
        bail!("invalid terrain height");
    }
    Ok((heights, plane_types, plane_heights))
}

/// terrain-object-cells.ts terrainObjectCells: per object ordinal, the window-local rectangles of
/// the terrain cells that list it (None: not published).
fn terrain_rects(row: &RegionRow) -> Result<Option<Vec<Vec<[f64; 4]>>>> {
    let c = &row.cells;
    let Some(off) = &c.object_index_offsets else { return Ok(None) };
    let count = c.count as usize;
    let column = |v: &Option<String>, bytes: usize| -> Result<Vec<u8>> {
        let raw = B64.decode(v.as_deref().ok_or_else(|| anyhow!("missing terrain object-cell column"))?)?;
        if raw.len() != bytes {
            bail!("invalid terrain object-cell column");
        }
        Ok(raw)
    };
    let offsets = column(&Some(off.clone()), (count + 1) * 4)?;
    let at = |i: usize| u32::from_le_bytes(offsets[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
    let length = at(count);
    if length > 1048576 {
        bail!("terrain object-cell budget");
    }
    let ids = column(&c.object_indices, length * 2)?;
    let cols: Vec<Vec<f32>> = [&c.min_x, &c.min_z, &c.max_x, &c.max_z].iter().map(|v| column(v, count * 4).map(|b| f32s(&b))).collect::<Result<_>>()?;
    let n = row.objects.len();
    let mut out = vec![vec![]; n];
    if at(0) != 0 {
        bail!("invalid terrain object-cell offsets");
    }
    let (ox, oz) = (row.dx as f64 * SECTOR as f64, row.dz as f64 * SECTOR as f64);
    for i in 0..count {
        let (a, b) = (at(i), at(i + 1));
        let r = [cols[0][i], cols[1][i], cols[2][i], cols[3][i]];
        if a > b || b > length || !r.iter().all(|v| v.is_finite()) || r[0] > r[2] || r[1] > r[3] {
            bail!("invalid terrain object cell");
        }
        let rect = [r[0] as f64 + ox, r[1] as f64 + oz, r[2] as f64 + ox, r[3] as f64 + oz];
        for j in a..b {
            let id = u16::from_le_bytes([ids[j * 2], ids[j * 2 + 1]]) as usize;
            if id >= n {
                bail!("invalid terrain object reference");
            }
            out[id].push(rect);
        }
    }
    Ok(Some(out))
}

/// topology.ts objectLinks: (target ordinal, target edge, source edge).
fn object_links(o: &ObjectWire) -> Result<Vec<(u32, u32, u32)>> {
    if o.link_edge_count == 0 {
        if o.link_edges.as_deref().is_some_and(|s| !s.is_empty()) {
            bail!("unexpected object links");
        }
        return Ok(vec![]);
    }
    let raw = B64.decode(o.link_edges.as_deref().ok_or_else(|| anyhow!("missing object link bytes"))?)?;
    if raw.len() != o.link_edge_count as usize * 6 {
        bail!("object link length");
    }
    Ok(raw
        .chunks_exact(6)
        .map(|c| (u16::from_le_bytes([c[0], c[1]]) as u32, u16::from_le_bytes([c[2], c[3]]) as u32, u16::from_le_bytes([c[4], c[5]]) as u32))
        .collect())
}

/// A wall segment in window-local units; one-sided walls keep (flags, source-cell centroid).
#[derive(Debug, Clone)]
struct Wall {
    a: (f32, f32),
    b: (f32, f32),
    side: Option<(u32, f32, f32)>,
}

/// The collision window around one region, shared by every character in it.
pub struct Product {
    pub region: u16,
    pub serial: u64,
    /// By offset from `region`; shared with the other windows that cover the same region.
    pub(crate) grids: HashMap<(i32, i32), Arc<Grid>>,
    walls: Vec<Wall>,
    buckets: HashMap<(i32, i32), Vec<u32>>,
    /// The client's movement clipper over the same load (None when its data was refused).
    pub(crate) clip: Option<crate::clip::Clipper>,
    /// Why the clipper was refused, if it was.
    pub clip_error: Option<String>,
}

fn grid_bytes(s: &str, size: usize) -> Result<Vec<u8>> {
    let b = B64.decode(s)?;
    if b.len() != size {
        bail!("invalid navigation grid");
    }
    Ok(b)
}

/// terrain-object-cells.ts: how many terrain cells list each object (None: not published).
fn terrain_cells(row: &RegionRow) -> Result<Option<Vec<u32>>> {
    let (Some(off), Some(ids)) = (&row.cells.object_index_offsets, &row.cells.object_indices) else { return Ok(None) };
    let count = row.cells.count as usize;
    let off = B64.decode(off)?;
    let ids = B64.decode(ids)?;
    if off.len() != (count + 1) * 4 {
        bail!("invalid terrain object-cell offsets");
    }
    let at = |i: usize| u32::from_le_bytes(off[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
    let mut per = vec![0u32; row.objects.len()];
    for i in 0..count {
        for j in at(i)..at(i + 1) {
            let id = u16::from_le_bytes(ids.get(j * 2..j * 2 + 2).ok_or_else(|| anyhow!("terrain object index"))?.try_into()?) as usize;
            if let Some(n) = per.get_mut(id) {
                *n += 1;
            }
        }
    }
    Ok(Some(per))
}

/// topology.ts objectLinks: the linked edge ids.
fn link_edges(o: &ObjectWire) -> Result<HashSet<u32>> {
    if o.link_edge_count == 0 {
        return Ok(HashSet::new());
    }
    let raw = B64.decode(o.link_edges.as_deref().ok_or_else(|| anyhow!("missing object link bytes"))?)?;
    if raw.len() != o.link_edge_count as usize * 6 {
        bail!("object link length");
    }
    Ok(raw.chunks_exact(6).map(|c| u16::from_le_bytes([c[4], c[5]]) as u32).collect())
}

struct Caches {
    catalog: tokio::sync::OnceCell<Arc<HashMap<String, Vec<CatalogRow>>>>,
    resources: Mutex<HashMap<String, Arc<ResourceIndex>>>,
    meshes: Mutex<HashMap<String, Option<Arc<Mesh>>>>,
    /// A region's grid by region while some window holds it: the windows of neighbouring regions
    /// cover mostly the same regions (a window spans 3x3), and each would hold its own copy.
    grids: Mutex<HashMap<u16, Weak<Grid>>>,
    serial: Mutex<u64>,
}

struct ResourceIndex {
    bsr: HashMap<u32, String>,
    /// Inline meshes (city bundles) by source path, or the mesh files to read.
    inline: HashMap<String, Arc<Mesh>>,
    files: HashMap<String, String>,
}

fn caches() -> &'static Caches {
    static C: OnceLock<Caches> = OnceLock::new();
    C.get_or_init(|| Caches {
        catalog: tokio::sync::OnceCell::new(),
        resources: Mutex::new(HashMap::new()),
        meshes: Mutex::new(HashMap::new()),
        grids: Mutex::new(HashMap::new()),
        serial: Mutex::new(0),
    })
}

fn index_of(res: Resources) -> Result<ResourceIndex> {
    let bsr = res.bsr.into_iter().filter_map(|r| Some((r.object_id, r.primary_mesh_path?.to_lowercase()))).collect();
    let mut inline = HashMap::new();
    for m in res.meshes.unwrap_or_default() {
        if let Some(mesh) = decode_mesh(&m)? {
            inline.insert(m.source_path.to_lowercase(), Arc::new(mesh));
        }
    }
    let files = res.mesh_files.unwrap_or_default().into_iter().map(|f| (f.source_path.to_lowercase(), f.public_path)).collect();
    Ok(ResourceIndex { bsr, inline, files })
}

async fn catalog(assets: &Assets) -> Result<Arc<HashMap<String, Vec<CatalogRow>>>> {
    caches()
        .catalog
        .get_or_try_init(|| async {
            let b = assets.read("/assets/world/world-region-catalog.json").await?;
            Ok::<_, anyhow::Error>(Arc::new(serde_json::from_slice::<Catalog>(&b).context("region catalog")?.regions_by_id))
        })
        .await
        .cloned()
}

fn region_key(r: i32) -> String {
    format!("0x{r:04x}")
}

/// The game publishes no navigation for this region.
#[derive(Debug)]
pub struct Unpublished(pub u16);

impl std::fmt::Display for Unpublished {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "no published navigation for region {:#06x}", self.0)
    }
}

impl std::error::Error for Unpublished {}

/// Read and build the collision window around `region`.
pub(crate) async fn build_window(assets: &Assets, region: u16) -> Result<Product> {
    let cat = catalog(assets).await?;
    let id = region as i32;
    let (sx, sz) = (id & 0xff, (id >> 8) & 0x7f);
    let first = cat.get(&region_key(id)).and_then(|v| v.first()).ok_or(Unpublished(region))?;
    let bundle: Bundle = serde_json::from_slice(&assets.read(&first.bundle).await?).context("region bundle")?;
    if bundle.navmesh.tile_size != 20 || bundle.navmesh.tiles_per_axis != 96 {
        bail!("unsupported collision data");
    }
    // Rebase the bundle's rows to the requested sector; fill the missing 3x3 neighbours.
    let mut rows: Vec<RegionRow> = vec![];
    let mut sources: Vec<Option<BundleObjects>> = vec![];
    let (bx, bz) = (bundle.source.sector_x, bundle.source.sector_y);
    for mut r in bundle.navmesh.regions {
        r.dx += bx - sx;
        r.dz += bz - sz;
        if r.dx.abs() <= 1 && r.dz.abs() <= 1 {
            rows.push(r);
        }
    }
    if !rows.iter().any(|r| r.dx == 0 && r.dz == 0) {
        bail!("navigation bundle does not cover region {region:#06x}");
    }
    let mut row_source: Vec<usize> = vec![0; rows.len()];
    sources.push(bundle.objects);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let (x, z) = (sx + dx, sz + dz);
            if !(0..=255).contains(&x) || !(0..=127).contains(&z) || rows.iter().any(|r| r.dx == dx && r.dz == dz) {
                continue;
            }
            let Some(entry) = cat.get(&region_key(x | (z << 8))).and_then(|v| v.iter().find(|r| r.area == "outdoor")).cloned() else { continue };
            let nb: Bundle = serde_json::from_slice(&assets.read(&entry.bundle).await?).context("neighbour bundle")?;
            let (nx, nz) = (nb.source.sector_x, nb.source.sector_y);
            let Some(mut row) = nb.navmesh.regions.into_iter().find(|r| nx + r.dx == x && nz + r.dz == z) else {
                bail!("neighbour navigation coverage missing");
            };
            row.dx = dx;
            row.dz = dz;
            rows.push(row);
            sources.push(nb.objects);
            row_source.push(sources.len() - 1);
        }
    }
    // Resource indices: inline (city bundles) or the shared outdoor index, parsed once.
    let mut indices: Vec<Arc<ResourceIndex>> = vec![];
    let mut seen_paths = HashSet::new();
    for (i, src) in sources.into_iter().enumerate() {
        let has_objects = rows.iter().zip(&row_source).any(|(r, s)| *s == i && !r.objects.is_empty());
        let Some(src) = src else {
            if has_objects {
                bail!("missing navigation resource index");
            }
            continue;
        };
        if let Some(res) = src.resources {
            indices.push(Arc::new(index_of(res)?));
            continue;
        }
        let Some(path) = src.resource_index else {
            if has_objects {
                bail!("missing navigation resource index");
            }
            continue;
        };
        if !seen_paths.insert(path.clone()) {
            continue;
        }
        let cached = caches().resources.lock().unwrap().get(&path).cloned();
        let idx = match cached {
            Some(x) => x,
            None => {
                let res: Resources = serde_json::from_slice(&assets.read(&path).await?).context("object resource index")?;
                let x = Arc::new(index_of(res)?);
                caches().resources.lock().unwrap().insert(path.clone(), x.clone());
                x
            }
        };
        indices.push(idx);
    }
    let mut grids = HashMap::new();
    let mut walls = vec![];
    // The clipper's placements (navigation.ts resolve), built in the same pass; any refusal of its
    // columns disables the clipper alone.
    let mut clip_error: Option<String> = None;
    let mut objects: Vec<crate::clip::Placement> = vec![];
    // Per (row, ordinal): the object index of its mesh (None: no navigation mesh), and its links.
    let mut identity: Vec<Vec<Option<usize>>> = vec![];
    let mut wire_links: Vec<(usize, Vec<(u32, u32, u32)>)> = vec![];
    for (ri, row) in rows.iter().enumerate() {
        let (heights, plane_types, plane_heights) = match clip_columns(row) {
            Ok(c) => c,
            Err(e) => {
                clip_error.get_or_insert(e.to_string());
                (None, None, None)
            }
        };
        let grid = Grid {
            blocked: grid_bytes(&row.blocked_tiles, TILES * TILES)?,
            cells: grid_bytes(&row.tile_cell_ids, TILES * TILES * 4)?.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect(),
            count: row.cells.count,
            heights,
            plane_types,
            plane_heights,
        };
        grids.insert((row.dx, row.dz), shared_grid((((sz + row.dz) << 8) | (sx + row.dx)) as u16, grid));
        let tcells = terrain_cells(row)?;
        let rects = terrain_rects(row).unwrap_or_else(|e| {
            clip_error.get_or_insert(e.to_string());
            None
        });
        let mut ids = vec![];
        for (ordinal, o) in row.objects.iter().enumerate() {
            let path = indices.iter().find_map(|ix| ix.bsr.get(&o.asset_id)).cloned().ok_or_else(|| anyhow!("missing navigation BSR {}", o.asset_id))?;
            let Some(mesh) = mesh_for(assets, &indices, &path).await? else {
                ids.push(None);
                continue;
            };
            let terrain = tcells.as_ref().map(|v| v[ordinal]);
            let links = link_edges(o)?;
            add_walls(&mut walls, &mesh, o.x as f32 + row.dx as f32 * SECTOR, o.z as f32 + row.dz as f32 * SECTOR, o.yaw as f32, terrain, &links);
            match (o.y, object_links(o)) {
                (Some(y), Ok(l)) if [o.x, y, o.z, o.yaw].iter().all(|v| v.is_finite()) => {
                    ids.push(Some(objects.len()));
                    wire_links.push((objects.len(), l));
                    objects.push(crate::clip::Placement::new(
                        o.x + row.dx as f64 * SECTOR as f64,
                        y,
                        o.z + row.dz as f64 * SECTOR as f64,
                        o.yaw,
                        mesh,
                        rects.as_ref().map(|r| r[ordinal].clone()),
                    ));
                }
                (_, Err(e)) => {
                    clip_error.get_or_insert(e.to_string());
                    ids.push(None);
                }
                _ => {
                    clip_error.get_or_insert("invalid collision placement".into());
                    ids.push(None);
                }
            }
        }
        identity.push(ids);
        let _ = ri;
    }
    // navigation.ts: links name an ordinal of the same row; both ends must carry one mesh.
    if clip_error.is_none() {
        let row_of: HashMap<usize, usize> = identity.iter().enumerate().flat_map(|(r, ids)| ids.iter().flatten().map(move |&o| (o, r))).collect();
        'links: for (at, links) in &wire_links {
            let r = row_of[at];
            for &(target, target_edge, edge) in links {
                if target == 65535 {
                    continue;
                }
                let Some(slot) = identity[r].get(target as usize) else {
                    clip_error = Some("missing object link placement".into());
                    break 'links;
                };
                let Some(t) = *slot else {
                    clip_error = Some("ambiguous object link mesh".into());
                    break 'links;
                };
                objects[*at].links.push(crate::clip::Link { target: t, target_edge: target_edge as usize, edge: edge as usize });
            }
        }
    }
    // Kept as long as the window: without the room they grew into by pushing.
    walls.shrink_to_fit();
    objects.shrink_to_fit();
    let clip = match clip_error {
        None => match crate::clip::Clipper::new(region, objects) {
            Ok(c) => Some(c),
            Err(e) => {
                clip_error = Some(e.to_string());
                None
            }
        },
        Some(_) => None,
    };
    let mut buckets: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    for (i, w) in walls.iter().enumerate() {
        let (x0, x1) = (((w.a.0.min(w.b.0) - 2.0) / BUCKET).floor() as i32, ((w.a.0.max(w.b.0) + 2.0) / BUCKET).floor() as i32);
        let (z0, z1) = (((w.a.1.min(w.b.1) - 2.0) / BUCKET).floor() as i32, ((w.a.1.max(w.b.1) + 2.0) / BUCKET).floor() as i32);
        if (x1 - x0 + 1) * (z1 - z0 + 1) > 10000 {
            bail!("oversized collision wall");
        }
        for x in x0..=x1 {
            for z in z0..=z1 {
                buckets.entry((x, z)).or_default().push(i as u32);
            }
        }
    }
    let serial = {
        let mut s = caches().serial.lock().unwrap();
        *s += 1;
        *s
    };
    Ok(Product { region, serial, grids, walls, buckets, clip, clip_error })
}

/// The grid of `region` another window holds if it is the same, else this one (kept for the next).
fn shared_grid(region: u16, grid: Grid) -> Arc<Grid> {
    let mut g = caches().grids.lock().unwrap();
    if let Some(held) = g.get(&region).and_then(Weak::upgrade) {
        if held.same(&grid) {
            return held;
        }
    }
    g.retain(|_, w| w.strong_count() > 0);
    let grid = Arc::new(grid);
    g.insert(region, Arc::downgrade(&grid));
    grid
}

/// The regions whose grids some window holds (tests).
pub fn grids_held() -> usize {
    let mut g = caches().grids.lock().unwrap();
    g.retain(|_, w| w.strong_count() > 0);
    g.len()
}

async fn mesh_for(assets: &Assets, indices: &[Arc<ResourceIndex>], path: &str) -> Result<Option<Arc<Mesh>>> {
    if let Some(m) = indices.iter().find_map(|ix| ix.inline.get(path)) {
        return Ok(Some(m.clone()));
    }
    if let Some(m) = caches().meshes.lock().unwrap().get(path) {
        return Ok(m.clone());
    }
    let file = indices.iter().find_map(|ix| ix.files.get(path)).cloned().ok_or_else(|| anyhow!("missing navigation mesh {path}"))?;
    let body: MeshFileBody = serde_json::from_slice(&assets.read(&file).await?).context("object mesh")?;
    let mesh = decode_mesh(&body.mesh)?.map(Arc::new);
    caches().meshes.lock().unwrap().insert(path.to_string(), mesh.clone());
    Ok(mesh)
}

/// Which mesh edges are walls for the flat planner.
fn add_walls(out: &mut Vec<Wall>, m: &Mesh, px: f32, pz: f32, yaw: f32, terrain: Option<u32>, linked: &HashSet<u32>) {
    if m.pass_through || terrain == Some(0) {
        return;
    }
    let (c, s) = (yaw.cos(), yaw.sin());
    let vertex = |id: u32| {
        let v = m.verts[id as usize];
        (c * v[0] - s * v[2] + px, s * v[0] + c * v[2] + pz)
    };
    for (i, e) in m.edges.iter().enumerate() {
        let (outline, flags) = (e[5] == 0, e[4]);
        if outline && flags == 0 {
            continue;
        }
        if terrain.is_some() && (!outline || flags & 0x10 != 0) {
            continue;
        }
        if outline && flags & 8 != 0 && linked.contains(&(i as u32)) {
            continue;
        }
        if !outline && flags & 3 == 0 {
            continue;
        }
        let mut side = None;
        if flags & 8 == 0 && flags & 3 != 3 && flags & 3 != 0 {
            if let Some(cell) = m.cells.get(e[2] as usize) {
                let pts: Vec<(f32, f32)> = cell.iter().map(|v| vertex(*v as u32)).collect();
                side = Some((flags, (pts[0].0 + pts[1].0 + pts[2].0) / 3.0, (pts[0].1 + pts[1].1 + pts[2].1) / 3.0));
            }
        }
        out.push(Wall { a: vertex(e[0]), b: vertex(e[1]), side });
    }
}

// ───────────────────────────── the planner ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Avoid {
    pub x: f32,
    pub z: f32,
    pub r: f32,
}

fn cross(p: (f32, f32), q: (f32, f32), r: (f32, f32)) -> f32 {
    (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
}

fn near_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let n = dx * dx + dz * dz;
    let t = if n > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / n).clamp(0.0, 1.0) } else { 0.0 };
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dz).powi(2)).sqrt()
}

/// Region-to-region offset; None across dungeons.
pub fn region_delta(a: &Pos, b: &Pos) -> Option<(f32, f32)> {
    if (a.region | b.region) & DUNGEON != 0 {
        return (a.region == b.region).then_some((b.x - a.x, b.z - a.z));
    }
    Some((
        b.x - a.x + ((b.region & 255) as f32 - (a.region & 255) as f32) * SECTOR,
        b.z - a.z + ((b.region >> 8) as f32 - (a.region >> 8) as f32) * SECTOR,
    ))
}

impl Product {
    /// A window with nothing in it (the window cache's tests).
    #[cfg(test)]
    pub(crate) fn empty(region: u16) -> Product {
        Product { region, serial: 0, grids: HashMap::new(), walls: vec![], buckets: HashMap::new(), clip: None, clip_error: None }
    }

    pub fn local(&self, p: &Pos) -> Option<(f32, f32)> {
        region_delta(&Pos { region: self.region, x: 0.0, y: 0.0, z: 0.0 }, p)
    }

    pub fn pose(&self, p: (f32, f32), y: f32) -> Pos {
        let (sx, sz) = ((p.0 / SECTOR).floor(), (p.1 / SECTOR).floor());
        let rx = (self.region & 255) as i32 + sx as i32;
        let rz = (self.region >> 8) as i32 + sz as i32;
        Pos { region: ((rz.clamp(0, 127) as u16) << 8) | rx.clamp(0, 255) as u16, x: p.0 - sx * SECTOR, y, z: p.1 - sz * SECTOR }
    }

    pub fn covered(&self, x: f32, z: f32) -> bool {
        self.grids.contains_key(&((x / SECTOR).floor() as i32, (z / SECTOR).floor() as i32))
    }

    pub fn open(&self, x: f32, z: f32, avoid: &[Avoid]) -> bool {
        let (sx, sz) = ((x / SECTOR).floor() as i32, (z / SECTOR).floor() as i32);
        let Some(g) = self.grids.get(&(sx, sz)) else { return false };
        if avoid.iter().any(|a| ((x - a.x).powi(2) + (z - a.z).powi(2)).sqrt() < a.r) {
            return false;
        }
        let tx = ((x - sx as f32 * SECTOR) / TILE).floor() as usize;
        let tz = ((z - sz as f32 * SECTOR) / TILE).floor() as usize;
        let i = tz.min(TILES - 1) * TILES + tx.min(TILES - 1);
        g.blocked[i] == 0 && g.cells[i] < g.count
    }

    /// A straight walk from `a` to `b` meets neither closed terrain nor, with 2 units to spare, a wall.
    pub fn clear(&self, a: (f32, f32), b: (f32, f32), avoid: &[Avoid]) -> bool {
        if !route_search::terrain_lets(self, a, b, avoid) {
            return false;
        }
        let mut seen = HashSet::new();
        for bucket in route_search::buckets_along(a, b, BUCKET) {
            for &wi in self.buckets.get(&bucket).map(Vec::as_slice).unwrap_or(&[]) {
                if !seen.insert(wi) {
                    continue;
                }
                let w = &self.walls[wi as usize];
                let (c, d) = (w.a, w.b);
                if let Some((flags, cx, cz)) = w.side {
                    let side = cross(c, d, (cx, cz));
                    let approach = { let v = cross(c, d, a); if v != 0.0 { v } else { -cross(c, d, b) } };
                    if side.abs() > 1e-9 && !(if approach * side > 0.0 { flags & 2 != 0 } else { flags & 1 != 0 }) {
                        continue;
                    }
                }
                let intersects = cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0;
                let near = near_segment(a, c, d).min(near_segment(b, c, d)).min(near_segment(c, a, b)).min(near_segment(d, a, b));
                if intersects || near < 2.0 {
                    return false;
                }
            }
        }
        true
    }

    /// The points to walk from `from` to `to` (route_search.rs).
    pub fn plan(&self, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid], max_nodes: usize) -> Option<Vec<Pos>> {
        route_search::plan(self, from, to, arrival, avoid, max_nodes, true)
    }

    /// The same without the clipper.
    pub fn plan_tiles(&self, from: &Pos, to: &Pos, arrival: f32, avoid: &[Avoid], max_nodes: usize) -> Option<Vec<Pos>> {
        route_search::plan(self, from, to, arrival, avoid, max_nodes, false)
    }

    /// Is the clipper installed for this window?
    pub fn clipper_ready(&self) -> bool {
        self.clip.is_some()
    }

    /// The clipper's placed objects (0 without clipper).
    pub fn clip_objects(&self) -> usize {
        self.clip.as_ref().map_or(0, |c| c.object_count())
    }

    /// Clipper diagnostics: (objects, links, largest mesh cell count, largest mesh edge count).
    pub fn clip_stats(&self) -> (usize, usize, usize, usize) {
        self.clip.as_ref().map_or((0, 0, 0, 0), |c| {
            let (l, cells, edges) = c.stats();
            (c.object_count(), l, cells, edges)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_local(&self, from: &Pos, to: &Pos, start: (f32, f32), goal: (f32, f32), arrival: f32, avoid: &[Avoid], max_nodes: usize) -> Option<Vec<Pos>> {
        if !self.open(start.0, start.1, avoid) {
            return None;
        }
        let dist = |a: (f32, f32), b: (f32, f32)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
        if dist(start, goal) < 1800.0 && self.clear(start, goal, avoid) {
            return Some(vec![*to]);
        }
        let center = |p: (i32, i32)| (p.0 as f32 * TILE + 10.0, p.1 as f32 * TILE + 10.0);
        let h = |p: (i32, i32)| dist(center(p), goal) / TILE;
        // Dense arrays over the 3x3 window (tiles -96..192 on each axis).
        const W: i32 = 288;
        let idx = |p: (i32, i32)| -> Option<usize> {
            let (x, z) = (p.0 + 96, p.1 + 96);
            (0..W).contains(&x).then_some(())?;
            (0..W).contains(&z).then_some((z * W + x) as usize)
        };
        let n = (W * W) as usize;
        let mut g = vec![f32::INFINITY; n];
        let mut parent = vec![u32::MAX; n];
        let mut closed = vec![false; n];
        let first = ((start.0 / TILE).floor() as i32, (start.1 / TILE).floor() as i32);
        let fi = idx(first)?;
        g[fi] = 0.0;
        #[derive(PartialEq)]
        struct Node(f32, (i32, i32));
        impl Eq for Node {}
        impl PartialOrd for Node {
            fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(o))
            }
        }
        impl Ord for Node {
            fn cmp(&self, o: &Self) -> std::cmp::Ordering {
                o.0.total_cmp(&self.0)
            }
        }
        let mut heap = BinaryHeap::new();
        heap.push(Node(h(first), first));
        let (mut best, mut reached) = (first, false);
        let mut visited = 0;
        const NEIGHBOURS: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)];
        while let Some(Node(_, p)) = heap.pop() {
            if visited >= max_nodes {
                break;
            }
            visited += 1;
            let pi = idx(p)?;
            if closed[pi] {
                continue;
            }
            closed[pi] = true;
            if h(p) < h(best) {
                best = p;
            }
            let a = if p == first { start } else { center(p) };
            if dist(a, goal) <= arrival || (h(p) < 2.0 && self.clear(a, goal, avoid)) {
                best = p;
                reached = true;
                break;
            }
            for (dx, dz) in NEIGHBOURS {
                let q = (p.0 + dx, p.1 + dz);
                let Some(qi) = idx(q) else { continue };
                let qg = g[pi] + ((dx * dx + dz * dz) as f32).sqrt();
                if closed[qi] || qg >= g[qi] || !self.clear(a, center(q), avoid) {
                    continue;
                }
                if dx != 0 && dz != 0 && (!self.open(a.0 + dx as f32 * TILE, a.1, avoid) || !self.open(a.0, a.1 + dz as f32 * TILE, avoid)) {
                    continue;
                }
                g[qi] = qg;
                parent[qi] = pi as u32;
                heap.push(Node(qg + h(q), q));
            }
        }
        let goal_covered = self.covered(goal.0, goal.1);
        if !reached && (goal_covered || h(first) - h(best) < 2.0) {
            return Some(vec![]);
        }
        let mut path = vec![];
        let mut at = idx(best)?;
        while at != fi && at != u32::MAX as usize {
            let (x, z) = ((at as i32 % W) - 96, (at as i32 / W) - 96);
            path.push(center((x, z)));
            at = parent[at] as usize;
        }
        path.reverse();
        if reached && (arrival == 0.0 || dist(center(best), goal) > arrival) {
            path.push(goal);
        }
        // Smooth only chords whose terrain and wall checks both pass.
        let mut out = vec![];
        let mut anchor = start;
        let mut i = 0;
        while i < path.len() {
            let mut j = i;
            while j + 1 < path.len() && dist(path[j + 1], anchor) < 600.0 && self.clear(anchor, path[j + 1], avoid) {
                j += 1;
            }
            out.push(self.pose(path[j], from.y));
            anchor = path[j];
            i = j + 1;
        }
        let _ = to;
        Some(out)
    }

    /// A point on the straight line towards `to`, at most `length` away and inside the window.
    pub fn leg_point(&self, from: &Pos, to: &Pos, length: f32) -> Option<Pos> {
        let d = region_delta(from, to)?;
        let start = self.local(from)?;
        let total = (d.0 * d.0 + d.1 * d.1).sqrt();
        if total <= 0.0 {
            return None;
        }
        let mut reach = length.min(total);
        while reach >= 100.0 {
            let p = (start.0 + d.0 / total * reach, start.1 + d.1 / total * reach);
            if self.covered(p.0, p.1) {
                return Some(self.pose(p, from.y));
            }
            reach *= 0.5;
        }
        None
    }

    /// The nearest walkable tile around a blocked point, searched outwards.
    pub fn snap(&self, point: &Pos, radius: f32) -> Option<Pos> {
        let p = self.local(point)?;
        if self.open(p.0, p.1, &[]) {
            return Some(*point);
        }
        let mut r = 20.0;
        while r <= radius {
            let steps = ((2.0 * std::f32::consts::PI * r / 20.0).ceil() as usize).max(8);
            for i in 0..steps {
                let a = i as f32 * 2.0 * std::f32::consts::PI / steps as f32;
                let (x, z) = (p.0 + a.cos() * r, p.1 + a.sin() * r);
                if self.open(x, z, &[]) {
                    return Some(self.pose((x, z), point.y));
                }
            }
            r += 20.0;
        }
        None
    }

    /// A blocked leg end replaced by a snapped or turned one that a route really reaches.
    pub fn detour(&self, from: &Pos, goal: &Pos, length: f32, radius: f32) -> Option<Pos> {
        let start = self.local(from)?;
        let d = region_delta(from, goal)?;
        let total = (d.0 * d.0 + d.1 * d.1).sqrt();
        if total <= 0.0 {
            return None;
        }
        let reach = length.min(total);
        let base = d.1.atan2(d.0);
        let point = |angle: f32| {
            let p = (start.0 + angle.cos() * reach, start.1 + angle.sin() * reach);
            self.covered(p.0, p.1).then(|| self.pose(p, from.y))
        };
        let mut candidates = vec![];
        if let Some(s) = point(base).and_then(|s| self.snap(&s, radius)) {
            candidates.push(s);
        }
        if reach > 200.0 {
            let p = (start.0 + base.cos() * reach * 0.5, start.1 + base.sin() * reach * 0.5);
            if self.covered(p.0, p.1) {
                candidates.push(self.pose(p, from.y));
            }
        }
        for turn in [0.5f32, -0.5, 1.0, -1.0, 1.5, -1.5] {
            if let Some(t) = point(base + turn) {
                candidates.push(t);
            }
        }
        candidates.into_iter().find(|c| {
            self.plan_tiles(from, c, 0.0, &[], 20000)
                .and_then(|r| r.last().copied())
                .and_then(|last| last.dist(c))
                .is_some_and(|d| d <= 15.0)
        })
    }

    pub fn wall_count(&self) -> usize {
        self.walls.len()
    }

    /// The regions this window covers (its own and the neighbours published).
    pub fn regions(&self) -> Vec<u16> {
        let (x, z) = ((self.region & 255) as i32, (self.region >> 8) as i32);
        self.grids.keys().map(|(dx, dz)| (((z + dz) << 8) | (x + dx)) as u16).collect()
    }

    /// This window and `other` hold one copy of `region`'s grid (tests).
    pub fn same_grid(&self, other: &Product, region: u16) -> bool {
        let at = |p: &Product| p.grids.get(&((region & 255) as i32 - (p.region & 255) as i32, (region >> 8) as i32 - (p.region >> 8) as i32)).cloned();
        matches!((at(self), at(other)), (Some(a), Some(b)) if Arc::ptr_eq(&a, &b))
    }

    /// An estimate of the heap this window holds, by part (see `WindowBytes`); its grids are
    /// counted whole, also those it shares with other windows.
    pub fn heap_bytes(&self) -> WindowBytes {
        let mut b = WindowBytes {
            grids: table_bytes(&self.grids) + self.grids.values().map(|g| g.heap_bytes()).sum::<usize>(),
            walls: self.walls.capacity() * std::mem::size_of::<Wall>(),
            buckets: table_bytes(&self.buckets) + self.buckets.values().map(|v| v.capacity() * 4).sum::<usize>(),
            ..Default::default()
        };
        if let Some(c) = &self.clip {
            (b.placements, b.clip_index) = c.heap_bytes();
            (b.moves, b.failures, b.graph) = c.memory.heap_bytes();
        }
        b
    }
}

#[cfg(test)]
mod grid_sharing {
    use super::*;

    fn grid(blocked: u8, height: f32) -> Grid {
        Grid { blocked: vec![blocked; TILES * TILES], cells: vec![0; TILES * TILES], count: 1, heights: Some(vec![height; 97 * 97]), plane_types: None, plane_heights: None }
    }

    // Regions no other test builds a window for (the cache is the process's).
    const A: u16 = 0x7f01;
    const B: u16 = 0x7f03;

    #[test]
    fn the_same_grid_is_held_once_while_held() {
        let first = shared_grid(A, grid(0, 1.0));
        let second = shared_grid(A, grid(0, 1.0));
        assert!(Arc::ptr_eq(&first, &second), "one copy for two windows");
        // Different contents (another version of the data): its own copy.
        let other = shared_grid(A, grid(1, 1.0));
        assert!(!Arc::ptr_eq(&first, &other));
        // Heights the same by value but not by bits are not the same grid.
        let zero = shared_grid(B, grid(0, 0.0));
        let negative = shared_grid(B, grid(0, -0.0));
        assert!(!Arc::ptr_eq(&zero, &negative));
    }

    #[test]
    fn a_grid_nobody_holds_goes() {
        const C: u16 = 0x7f05;
        let first = shared_grid(C, grid(0, 2.0));
        let weak = Arc::downgrade(&first);
        drop(first);
        assert!(weak.upgrade().is_none(), "the cache does not keep it");
        let again = shared_grid(C, grid(0, 2.0));
        assert_eq!(Arc::strong_count(&again), 1, "built anew, held by its window alone");
        assert!(caches().grids.lock().unwrap().get(&C).is_some_and(|w| w.strong_count() == 1));
    }
}
