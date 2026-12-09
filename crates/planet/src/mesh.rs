//! Level-of-detail tiles and mesh generation into plain buffers.
//!
//! Each cube face is a quadtree. A tile at `level` covers `n / 2^level`
//! fine-grid samples per edge and is always meshed as `TILE_QUADS` by
//! `TILE_QUADS` quads, so coarse tiles skip samples. Tile edges carry a skirt
//! that hangs down to hide cracks between neighbours at different levels.

use crate::cube::{self, Face};
use crate::deposits::SurfaceHints;
use crate::geology::{Material, Ores};
use crate::terrain::Planet;
use glam::{DVec3, Vec3};

/// Quads per tile edge at every level.
pub const TILE_QUADS: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub face: Face,
    pub level: u8,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    pub fn root(face: Face) -> Self {
        Self {
            face,
            level: 0,
            x: 0,
            y: 0,
        }
    }

    pub fn children(self) -> [TileId; 4] {
        let l = self.level + 1;
        let (x, y) = (self.x * 2, self.y * 2);
        [
            TileId {
                face: self.face,
                level: l,
                x,
                y,
            },
            TileId {
                face: self.face,
                level: l,
                x: x + 1,
                y,
            },
            TileId {
                face: self.face,
                level: l,
                x,
                y: y + 1,
            },
            TileId {
                face: self.face,
                level: l,
                x: x + 1,
                y: y + 1,
            },
        ]
    }

    /// Fine-grid samples per tile edge.
    pub fn span(self, n: u32) -> u32 {
        n >> self.level
    }

    /// Fine-grid stride between mesh vertices.
    pub fn stride(self, n: u32) -> u32 {
        self.span(n) / TILE_QUADS
    }

    /// Deepest level for a grid of `n`, where the stride is one sample.
    pub fn max_level(n: u32) -> u8 {
        (n / TILE_QUADS).trailing_zeros() as u8
    }

    /// Fine-grid coordinates of the tile's first sample.
    pub fn origin(self, n: u32) -> (u32, u32) {
        let s = self.span(n);
        (self.x * s, self.y * s)
    }

    /// Unit direction of the tile centre.
    pub fn centre_dir(self, n: u32) -> DVec3 {
        let (i0, j0) = self.origin(n);
        let h = self.span(n) as f64 * 0.5;
        cube::sample_dir(self.face, i0 as f64 + h, j0 as f64 + h, n)
    }

    /// Angle (radians) from the centre to the farthest corner.
    pub fn angular_radius(self, n: u32) -> f64 {
        let c = self.centre_dir(n);
        let (i0, j0) = self.origin(n);
        let s = self.span(n) as f64;
        [(0.0, 0.0), (s, 0.0), (0.0, s), (s, s)]
            .iter()
            .map(|&(di, dj)| {
                cube::sample_dir(self.face, i0 as f64 + di, j0 as f64 + dj, n).angle_between(c)
            })
            .fold(0.0, f64::max)
    }
}

/// What the surface is made of at one vertex.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceInfo {
    pub material: Material,
    pub ores: Ores,
    /// Metres below the original surface (negative where rubble is piled up).
    pub depth: f32,
    /// Small-scale variation in -1..1, for texturing the ground.
    pub grain: f32,
    /// Rust and frost on undug ground above shallow deposits.
    pub hints: SurfaceHints,
}

/// A tile mesh in plain buffers, ready to hand to any renderer.
pub struct TileMesh {
    /// Vertex positions relative to `origin`.
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub surface: Vec<SurfaceInfo>,
    pub indices: Vec<u32>,
    /// Planet-centred position the vertices are relative to.
    pub origin: Vec3,
}

/// Builds the mesh for `tile`.
pub fn build_tile_mesh(planet: &Planet, tile: TileId) -> TileMesh {
    let n = planet.n();
    let q = TILE_QUADS as i32;
    let stride = tile.stride(n) as i32;
    let (i0, j0) = tile.origin(n);
    let (i0, j0) = (i0 as i32, j0 as i32);
    let w = (q + 3) as usize; // one extra ring for normals

    // Heights and directions on a (q + 3)^2 grid: indices -1..=q+1.
    let mut pts = Vec::with_capacity(w * w);
    for gy in -1..=q + 1 {
        for gx in -1..=q + 1 {
            let i = i0 + gx * stride;
            let j = j0 + gy * stride;
            let dir = cube::sample_dir(tile.face, i as f64, j as f64, n);
            let h = if (0..=n as i32).contains(&i) && (0..=n as i32).contains(&j) {
                planet.sample_height(tile.face, i as u32, j as u32)
            } else {
                planet.model_height_at_dir(dir)
            };
            pts.push(dir.as_vec3() * h);
        }
    }
    let at = |gx: i32, gy: i32| pts[((gy + 1) as usize) * w + (gx + 1) as usize];

    let origin = tile.centre_dir(n).as_vec3() * planet.spec.radius;
    let verts_per_row = (q + 1) as usize;
    let main = verts_per_row * verts_per_row;
    let mut positions = Vec::with_capacity(main + 4 * verts_per_row);
    let mut normals = Vec::with_capacity(main + 4 * verts_per_row);
    let mut surface = Vec::with_capacity(main + 4 * verts_per_row);

    for gy in 0..=q {
        for gx in 0..=q {
            let p = at(gx, gy);
            let du = at(gx + 1, gy) - at(gx - 1, gy);
            let dv = at(gx, gy + 1) - at(gx, gy - 1);
            let mut nrm = du.cross(dv).normalize_or_zero();
            if nrm.dot(p) < 0.0 {
                nrm = -nrm;
            }
            positions.push((p - origin).to_array());
            normals.push(nrm.to_array());
            surface.push(surface_info(
                planet,
                tile.face,
                i0 + gx * stride,
                j0 + gy * stride,
                p,
            ));
        }
    }

    let idx = |gx: i32, gy: i32| (gy as u32) * (q as u32 + 1) + gx as u32;
    let mut indices = Vec::with_capacity((q * q * 6) as usize + 4 * q as usize * 12);
    for gy in 0..q {
        for gx in 0..q {
            let (a, b, c, d) = (
                idx(gx, gy),
                idx(gx + 1, gy),
                idx(gx + 1, gy + 1),
                idx(gx, gy + 1),
            );
            indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }

    // Skirts: duplicate each edge vertex, pushed down toward the centre.
    let skirt_depth = (stride as f32 * planet.spec.radius * 1.6 / n as f32) * 2.0 + 1.0;
    let edges: [Vec<(i32, i32)>; 4] = [
        (0..=q).map(|g| (g, 0)).collect(),
        (0..=q).map(|g| (q, g)).collect(),
        (0..=q).map(|g| (g, q)).collect(),
        (0..=q).map(|g| (0, g)).collect(),
    ];
    for edge in edges {
        let start = positions.len() as u32;
        for &(gx, gy) in &edge {
            let k = idx(gx, gy) as usize;
            let p = Vec3::from_array(positions[k]) + origin;
            let down = p - p.normalize() * skirt_depth;
            positions.push((down - origin).to_array());
            normals.push(normals[k]);
            surface.push(surface[k]);
        }
        for s in 0..edge.len() as u32 - 1 {
            let (gx0, gy0) = edge[s as usize];
            let (gx1, gy1) = edge[s as usize + 1];
            let (t0, t1) = (idx(gx0, gy0), idx(gx1, gy1));
            let (b0, b1) = (start + s, start + s + 1);
            // Both windings, so the skirt shows from either side.
            indices.extend_from_slice(&[t0, b0, b1, t0, b1, t1, t0, b1, b0, t0, t1, b1]);
        }
    }

    TileMesh {
        positions,
        normals,
        surface,
        indices,
        origin,
    }
}

fn surface_info(planet: &Planet, face: Face, i: i32, j: i32, p: Vec3) -> SurfaceInfo {
    let n = planet.n() as i32;
    let dir = p.as_dvec3().normalize();
    let base = planet.spec.base_height(dir);
    let r = p.length();
    let (cut, fill) = if (0..=n).contains(&i) && (0..=n).contains(&j) {
        let e = planet.edit_at(face, i as u32, j as u32);
        (e.cut, e.fill)
    } else {
        (0.0, 0.0)
    };
    let material = if fill > 0.01 {
        Material::Rubble
    } else {
        planet.spec.material_at(dir, r - 0.05, base)
    };
    let ores = planet.spec.ores_at(p.normalize() * (r - 0.05), material);
    let grain = 0.6 * crate::noise::fbm(p / 4.0, planet.spec.seed ^ 0x51ab, 2)
        + 0.4 * crate::noise::gradient3(p / 0.9, planet.spec.seed ^ 0x77e1);
    let hints = if material == Material::Regolith && cut < 0.01 {
        planet.spec.surface_hints(dir, r)
    } else {
        SurfaceHints::default()
    };
    SurfaceInfo {
        material,
        ores,
        depth: cut - fill,
        grain,
        hints,
    }
}

/// Picks the tiles to draw: split while the camera is closer than
/// `split_factor` tile-widths to a tile, down to the deepest level.
pub fn select_tiles(planet: &Planet, camera: Vec3, split_factor: f32, out: &mut Vec<TileId>) {
    let n = planet.n();
    let max_level = TileId::max_level(n);
    let r = planet.spec.radius;
    let mut stack: Vec<TileId> = Face::ALL.iter().map(|&f| TileId::root(f)).collect();
    while let Some(t) = stack.pop() {
        let ang = t.angular_radius(n) as f32;
        let centre = t.centre_dir(n).as_vec3() * r;
        let size = ang * r * 2.0;
        // Distance to the tile's bounding sphere, roughly.
        let dist = ((camera - centre).length() - ang * r).max(0.0);
        if t.level < max_level && dist < size * split_factor {
            stack.extend(t.children());
        } else {
            out.push(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geology::PlanetSpec;

    #[test]
    fn tile_mesh_is_well_formed() {
        let p = Planet::new(PlanetSpec::starter_moon(3));
        for tile in [
            TileId::root(Face::PosY),
            TileId {
                face: Face::NegX,
                level: 5,
                x: 7,
                y: 20,
            },
        ] {
            let m = build_tile_mesh(&p, tile);
            assert_eq!(m.positions.len(), m.normals.len());
            assert_eq!(m.positions.len(), m.surface.len());
            assert!(m.indices.iter().all(|&i| (i as usize) < m.positions.len()));
            // Main-grid triangles face outward.
            let q = TILE_QUADS as usize;
            for tri in m.indices[..q * q * 6].chunks(3) {
                let [a, b, c] = [tri[0], tri[1], tri[2]]
                    .map(|i| Vec3::from_array(m.positions[i as usize]) + m.origin);
                assert!(
                    (b - a).cross(c - a).dot(a) > 0.0,
                    "inward triangle in {tile:?}"
                );
            }
        }
    }

    #[test]
    fn selection_refines_near_camera() {
        let p = Planet::new(PlanetSpec::starter_moon(3));
        let cam = Vec3::new(0.0, 1.0, 0.0) * (p.spec.radius + 2.0);
        let mut tiles = Vec::new();
        select_tiles(&p, cam, 1.5, &mut tiles);
        let max = tiles.iter().map(|t| t.level).max().unwrap();
        assert_eq!(max, TileId::max_level(p.n()));
        assert!(tiles.len() < 800, "{} tiles", tiles.len());
    }
}
