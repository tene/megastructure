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
use planet::{Planet, TileId, TileMesh};

/// Tiles split while the camera is closer than this many tile-widths.
const SPLIT_FACTOR: f32 = 1.6;
/// Most tile meshes built per frame.
const BUILD_BUDGET: usize = 64;

pub struct TerrainPlugin;

impl Plugin for TerrainPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<TerrainEdited>()
            .init_resource::<TerrainTiles>()
            .add_systems(Startup, setup_material)
            .add_systems(
                PostUpdate,
                (mark_dirty, update_tiles)
                    .chain()
                    .before(TransformSystems::Propagate),
            );
    }
}

/// The planet being played on.
#[derive(Resource, Deref, DerefMut)]
pub struct PlanetRes(pub Planet);

/// Sent after the terrain changes, so affected tiles get rebuilt.
#[derive(Message, Clone, Copy)]
pub struct TerrainEdited {
    pub dir: DVec3,
    pub angle: f64,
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
) {
    let Ok(cam) = focus.single() else { return };
    let mut desired = Vec::new();
    planet::select_tiles(&planet, cam.translation, SPLIT_FACTOR, &mut desired);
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
        let origin = t.centre_dir(planet.n()).as_vec3() * planet.spec.radius;
        let e = commands
            .spawn((
                Mesh3d(tiles.cache[&t].clone()),
                MeshMaterial3d(tiles.material.clone()),
                Transform::from_translation(origin),
            ))
            .id();
        tiles.shown.insert(t, e);
    }
    tiles.cache.retain(|t, _| desired_set.contains(t));
    tiles.dirty.retain(|t| desired_set.contains(t));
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
