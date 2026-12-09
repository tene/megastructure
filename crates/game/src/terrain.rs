//! Draws the planet: picks level-of-detail tiles around the camera, builds
//! their meshes in parallel with the `planet` crate, and rebuilds tiles that
//! an edit touched.

use crate::palette;
use bevy::asset::RenderAssetUsages;
use bevy::math::DVec3;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use planet::{EditResult, Planet, PlanetSpec, TileId, TileMesh};
use serde::{Deserialize, Serialize};

/// Tiles split while the camera is closer than this many tile-widths.
const SPLIT_FACTOR: f32 = 1.6;
/// Most tile meshes built per frame.
const BUILD_BUDGET: usize = 64;

pub struct TerrainPlugin;

impl Plugin for TerrainPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<TerrainEdited>()
            .init_resource::<TerrainTiles>()
            .init_resource::<TerrainLog>()
            .add_systems(Startup, setup_material)
            .add_systems(
                PostUpdate,
                (mark_dirty, update_tiles)
                    .chain()
                    .before(TransformSystems::Propagate)
                    .run_if(resource_exists::<PlanetRes>),
            );
    }
}

/// Which body something is on: an index into [`PlanetRes::bodies`].
pub type BodyId = u8;
/// The moon everyone starts on.
pub const STARTER: BodyId = 0;
/// Its smaller, darker sister moon.
pub const DARK_MOON: BodyId = 1;
/// How many walkable bodies there are.
pub const BODY_COUNT: BodyId = 2;

/// Every body that can be walked on and dug, and which one this game's
/// player is on. Dereferences to that one, the body being drawn; the host's
/// simulation picks bodies by id.
#[derive(Resource)]
pub struct PlanetRes {
    pub bodies: Vec<Planet>,
    pub here: BodyId,
}

impl PlanetRes {
    /// The solar system's walkable bodies, built from the world seed.
    pub fn new(seed: u32) -> Self {
        PlanetRes {
            bodies: vec![
                Planet::new(PlanetSpec::starter_moon(seed)),
                Planet::new(PlanetSpec::dark_moon(
                    seed.wrapping_mul(0x9e37_79b9) ^ 0x5bd1,
                )),
            ],
            here: STARTER,
        }
    }

    pub fn body(&self, id: BodyId) -> &Planet {
        &self.bodies[id as usize]
    }

    pub fn body_mut(&mut self, id: BodyId) -> &mut Planet {
        &mut self.bodies[id as usize]
    }

    /// The world seed (the starter moon's).
    pub fn seed(&self) -> u32 {
        self.bodies[STARTER as usize].spec.seed
    }
}

impl std::ops::Deref for PlanetRes {
    type Target = Planet;
    fn deref(&self) -> &Planet {
        &self.bodies[self.here as usize]
    }
}

impl std::ops::DerefMut for PlanetRes {
    fn deref_mut(&mut self) -> &mut Planet {
        let here = self.here as usize;
        &mut self.bodies[here]
    }
}

/// The body a machine, conveyor or player is on. Replicated.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnBody(pub BodyId);

/// Sent after the terrain changes, so affected tiles get rebuilt.
#[derive(Message, Clone, Copy)]
pub struct TerrainEdited {
    pub body: BodyId,
    pub dir: DVec3,
    pub angle: f64,
    /// How much the whole body just grew or shrank (1 for a local edit):
    /// what's on it moves with the ground.
    pub rescale: f32,
}

/// One change to the terrain. Edits are deterministic, so the host sends
/// these to everyone and each peer applies them to its own copy of the
/// planet, instead of sending the changed terrain itself.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum TerrainOp {
    /// A terraced pit, as dug by hand.
    Dig {
        centre: [f32; 3],
        radius: f32,
        depth: f32,
    },
    /// A steep-walled shaft, as dug by a drill.
    Shaft {
        centre: [f32; 3],
        radius: f32,
        depth: f32,
    },
    /// A mound of rubble.
    Dump {
        centre: [f32; 3],
        radius: f32,
        height: f32,
    },
    /// Pumps molten core out through a swarm's pit.
    TapCore { id: u32, kg: f64 },
    /// Creates or deepens a swarm's pit.
    Excavate {
        id: u32,
        centre: [f32; 3],
        radius: f32,
        floor: f32,
    },
    /// Shrinks the whole body, as a swarm takes it apart: `scale` of its
    /// original size.
    Shrink { scale: f32 },
}

impl TerrainOp {
    pub fn apply(&self, planet: &mut Planet) -> EditResult {
        match *self {
            TerrainOp::Dig {
                centre,
                radius,
                depth,
            } => planet.dig(centre.into(), radius, depth),
            TerrainOp::Shaft {
                centre,
                radius,
                depth,
            } => planet.dig_shaft(centre.into(), radius, depth),
            TerrainOp::Dump {
                centre,
                radius,
                height,
            } => planet.dump(centre.into(), radius, height),
            TerrainOp::Excavate {
                id,
                centre,
                radius,
                floor,
            } => planet.excavate(id, Vec3::from(centre).as_dvec3(), radius, floor),
            TerrainOp::TapCore { id, kg } => planet.tap_core(id, kg),
            TerrainOp::Shrink { scale } => {
                let before = planet.scale();
                planet.set_scale(scale);
                EditResult {
                    samples_changed: usize::from(planet.scale() != before),
                    affected_dir: DVec3::Y,
                    affected_angle: 0.0,
                    ..default()
                }
            }
        }
    }
}

/// Every terrain edit so far, in order: the host replays it to players who
/// join later, and saves it.
#[derive(Resource, Default)]
pub struct TerrainLog {
    /// Each edit and the body it was on, compacted (see [`TerrainLog::push`]).
    pub ops: Vec<(BodyId, TerrainOp)>,
    /// Edits not yet sent to the players already in the game.
    pub unsent: Vec<(BodyId, TerrainOp)>,
}

impl TerrainLog {
    /// Logs an edit. A swarm deepens its pit thousands of times, and only
    /// the deepest, widest pit matters, so a pit's steps fold into one edit
    /// (and so do its pumpings of the core): the log stays short, and
    /// loading a save or joining replays it quickly. Replaying the shorter
    /// log builds the same moon.
    pub fn push(&mut self, body: BodyId, op: TerrainOp) {
        self.unsent.push((body, op));
        self.record(body, op);
    }

    /// Logs an edit that everyone already has (when loading).
    pub fn record(&mut self, body: BodyId, op: TerrainOp) {
        let merged = match op {
            TerrainOp::Excavate {
                id, radius, floor, ..
            } => self
                .take(
                    body,
                    |o| matches!(o, TerrainOp::Excavate { id: i, .. } if *i == id),
                )
                .map(|old| match old {
                    TerrainOp::Excavate {
                        centre,
                        radius: r0,
                        floor: f0,
                        ..
                    } => TerrainOp::Excavate {
                        id,
                        centre,
                        radius: radius.max(r0),
                        floor: floor.min(f0),
                    },
                    _ => op,
                }),
            TerrainOp::TapCore { id, kg } => self
                .take(
                    body,
                    |o| matches!(o, TerrainOp::TapCore { id: i, .. } if *i == id),
                )
                .map(|old| match old {
                    TerrainOp::TapCore { kg: k0, .. } => TerrainOp::TapCore { id, kg: kg + k0 },
                    _ => op,
                }),
            // Shrinking again straight after shrinking: only the latest
            // size matters. (Edits in between were made at the size then,
            // so a shrink before them has to stay where it is.)
            TerrainOp::Shrink { .. } => {
                if let Some(i) = self.ops.iter().rposition(|(b, _)| *b == body)
                    && matches!(self.ops[i].1, TerrainOp::Shrink { .. })
                {
                    self.ops.remove(i);
                }
                None
            }
            _ => None,
        };
        self.ops.push((body, merged.unwrap_or(op)));
    }

    /// Removes and returns the last logged edit on `body` that matches.
    fn take(&mut self, body: BodyId, f: impl Fn(&TerrainOp) -> bool) -> Option<TerrainOp> {
        let i = self.ops.iter().rposition(|(b, o)| *b == body && f(o))?;
        Some(self.ops.remove(i).1)
    }
}

/// Applies an edit on the host: changes the body, logs it for the other
/// players, and queues the tiles it touched for rebuilding.
pub fn edit_terrain(
    planets: &mut PlanetRes,
    body: BodyId,
    log: &mut TerrainLog,
    edited: &mut MessageWriter<TerrainEdited>,
    op: TerrainOp,
) -> EditResult {
    let r = apply_and_mark(planets, body, edited, op);
    if r.samples_changed > 0 {
        log.push(body, op);
    }
    r
}

/// Applies an edit and queues the tiles it touched for rebuilding.
pub fn apply_and_mark(
    planets: &mut PlanetRes,
    body: BodyId,
    edited: &mut MessageWriter<TerrainEdited>,
    op: TerrainOp,
) -> EditResult {
    let before = planets.body(body).scale();
    let r = op.apply(planets.body_mut(body));
    if r.samples_changed > 0 {
        edited.write(TerrainEdited {
            body,
            dir: r.affected_dir,
            angle: r.affected_angle,
            rescale: planets.body(body).scale() / before,
        });
    }
    r
}

/// Marks the entity whose position drives level of detail.
#[derive(Component)]
pub struct LodFocus;

#[derive(Resource, Default)]
struct TerrainTiles {
    material: Handle<StandardMaterial>,
    /// Tiles currently on screen.
    shown: HashMap<TileId, Entity>,
    /// Built meshes, including ones waiting to be shown.
    cache: HashMap<TileId, Handle<Mesh>>,
    /// Tiles whose mesh is out of date.
    dirty: HashSet<TileId>,
    /// The body these tiles are of.
    body: BodyId,
    /// The scale the shown tiles are drawn at.
    scale: f32,
}

fn setup_material(
    mut tiles: ResMut<TerrainTiles>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    tiles.material = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 0.95,
        reflectance: 0.2,
        ..default()
    });
}

fn mark_dirty(
    mut edits: MessageReader<TerrainEdited>,
    planet: Res<PlanetRes>,
    mut tiles: ResMut<TerrainTiles>,
) {
    let n = planet.n();
    for e in edits.read() {
        if e.body != planet.here {
            continue;
        }
        let tiles = &mut *tiles;
        for &t in tiles.cache.keys() {
            // Skirts and normals reach one sample beyond the tile, so pad a little.
            let pad = 2.0 * t.stride(n) as f64 * std::f64::consts::FRAC_PI_2 / n as f64;
            if t.centre_dir(n).angle_between(e.dir) <= e.angle + t.angular_radius(n) + pad {
                tiles.dirty.insert(t);
            }
        }
    }
}

fn update_tiles(
    mut commands: Commands,
    planet: Res<PlanetRes>,
    focus: Query<&Transform, With<LodFocus>>,
    mut tiles: ResMut<TerrainTiles>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mesh3d: Query<&mut Mesh3d>,
    mut transforms: Query<&mut Transform, Without<LodFocus>>,
) {
    let Ok(cam) = focus.single() else { return };
    if tiles.body != planet.here {
        // Moved to another body: start again with its tiles.
        let tiles = &mut *tiles;
        for (_, e) in tiles.shown.drain() {
            commands.entity(e).despawn();
        }
        tiles.cache.clear();
        tiles.dirty.clear();
        tiles.body = planet.here;
    }
    // Tiles are built at the body's original size and drawn scaled.
    let scale = planet.scale();
    if tiles.scale != scale {
        tiles.scale = scale;
        for (t, &e) in &tiles.shown {
            if let Ok(mut tf) = transforms.get_mut(e) {
                *tf = tile_transform(&planet, *t, scale);
            }
        }
    }
    let mut desired = Vec::new();
    planet::select_tiles(&planet, cam.translation / scale, SPLIT_FACTOR, &mut desired);
    let desired_set: HashSet<TileId> = desired.iter().copied().collect();

    // Rebuild what is out of date (shown tiles first, so edits appear at
    // once), then what is missing.
    let mut todo: Vec<TileId> = tiles
        .dirty
        .iter()
        .copied()
        .filter(|t| tiles.shown.contains_key(t))
        .collect();
    todo.sort_by_key(|t| std::cmp::Reverse(t.level));
    let missing: Vec<TileId> = desired
        .iter()
        .copied()
        .filter(|t| !tiles.cache.contains_key(t))
        .collect();
    let missing_total = missing.len();
    todo.extend(missing);
    todo.truncate(BUILD_BUDGET.max(tiles.dirty.len()));

    let planet_ref: &Planet = &planet;
    let built: Vec<(TileId, TileMesh)> = ComputeTaskPool::get().scope(|s| {
        for &t in &todo {
            s.spawn(async move { (t, planet::build_tile_mesh(planet_ref, t)) });
        }
    });

    let mut built_missing = 0;
    for (t, m) in built {
        let was_cached = tiles.cache.contains_key(&t);
        if !was_cached {
            built_missing += 1;
        }
        let handle = meshes.add(to_bevy_mesh(&m));
        tiles.dirty.remove(&t);
        if let Some(&e) = tiles.shown.get(&t)
            && let Ok(mut m3) = mesh3d.get_mut(e)
        {
            m3.0 = handle.clone();
        }
        tiles.cache.insert(t, handle);
    }

    // Swap to the new tile set only once all of it is ready, so the planet
    // never shows holes.
    if built_missing < missing_total {
        return;
    }
    let tiles = &mut *tiles;
    tiles.shown.retain(|t, e| {
        let keep = desired_set.contains(t);
        if !keep {
            commands.entity(*e).despawn();
        }
        keep
    });
    for &t in &desired {
        if tiles.shown.contains_key(&t) {
            continue;
        }
        let e = commands
            .spawn((
                Mesh3d(tiles.cache[&t].clone()),
                MeshMaterial3d(tiles.material.clone()),
                tile_transform(&planet, t, scale),
            ))
            .id();
        tiles.shown.insert(t, e);
    }
    tiles.cache.retain(|t, _| desired_set.contains(t));
    tiles.dirty.retain(|t| desired_set.contains(t));
}

/// Where a tile is drawn, on a body scaled to `scale` of its original size.
fn tile_transform(planet: &Planet, t: TileId, scale: f32) -> Transform {
    let origin = t.centre_dir(planet.n()).as_vec3() * planet.spec.radius;
    Transform::from_translation(origin * scale).with_scale(Vec3::splat(scale))
}

fn to_bevy_mesh(m: &TileMesh) -> Mesh {
    let colors: Vec<[f32; 4]> = m.surface.iter().map(palette::surface_color).collect();
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, m.positions.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, m.normals.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
    .with_inserted_indices(Indices::U32(m.indices.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use planet::PlanetSpec;

    /// Folding a pit's steps together builds the same moon as replaying
    /// every step, even with digging and dumping in between.
    #[test]
    fn compacted_log_builds_the_same_moon() {
        let mut full = Planet::new(PlanetSpec::starter_moon(3));
        let mut short = Planet::new(PlanetSpec::starter_moon(3));
        let c = Vec3::new(0.45, 0.55, 0.70).normalize();
        let top = full.height_at_dir(c.as_dvec3());
        let side = c.any_orthonormal_vector();
        let at = |m: f32| (c + side * m / top).normalize() * top;
        let ops = [
            TerrainOp::Excavate {
                id: 0,
                centre: c.into(),
                radius: 20.0,
                floor: top - 10.0,
            },
            TerrainOp::Dig {
                centre: at(5.0).into(),
                radius: 4.0,
                depth: 6.0,
            },
            TerrainOp::Excavate {
                id: 0,
                centre: c.into(),
                radius: 30.0,
                floor: top - 30.0,
            },
            TerrainOp::Dump {
                centre: at(10.0).into(),
                radius: 5.0,
                height: 4.0,
            },
            TerrainOp::Dig {
                centre: at(70.0).into(),
                radius: 6.0,
                depth: 5.0,
            },
            TerrainOp::Excavate {
                id: 0,
                centre: c.into(),
                radius: 40.0,
                floor: top - 60.0,
            },
            TerrainOp::Dump {
                centre: at(90.0).into(),
                radius: 5.0,
                height: 3.0,
            },
            // The moon shrinks; a dig at that size; it shrinks on.
            TerrainOp::Shrink { scale: 0.95 },
            TerrainOp::Shrink { scale: 0.9 },
            TerrainOp::Dig {
                centre: (at(40.0) * 0.9).into(),
                radius: 5.0,
                depth: 4.0,
            },
            TerrainOp::Shrink { scale: 0.85 },
            TerrainOp::Shrink { scale: 0.8 },
        ];
        let mut log = TerrainLog::default();
        for op in ops {
            op.apply(&mut full);
            log.push(STARTER, op);
        }
        assert_eq!(log.ops.len(), 8);
        assert_eq!(full.scale(), 0.8);
        for (_, op) in &log.ops {
            op.apply(&mut short);
        }
        for i in -20..=20 {
            for j in -20..=20 {
                let d = (c + side * i as f32 * 6.0 / top + c.cross(side) * j as f32 * 6.0 / top)
                    .normalize()
                    .as_dvec3();
                let (a, b) = (full.height_at_dir(d), short.height_at_dir(d));
                assert!((a - b).abs() < 0.01, "{i},{j}: {a} vs {b}");
            }
        }
    }
}
