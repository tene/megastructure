//! Megastructure, prototype 1: dig a moon.
//!
//! Environment variables (handy for testing and screenshots):
//! - `MEGA_SEED`: world seed (default 1234).
//! - `MEGA_VIEW`: `walk` (default), `rim` (a pre-dug pit, seen from above)
//!   `orbit` (the whole moon), `prospect` (scanner out, above rust-stained
//!   ground over a shallow iron deposit) or `factory` (a drill on that
//!   deposit feeding a smelter and a silo).
//! - `MEGA_TOOL`: `scan` to start with the scanner out.
//! - `MEGA_SCREENSHOT`: save a screenshot to this path after the world has
//!   loaded, then quit.

mod factory;
mod hud;
mod palette;
mod player;
mod terrain;

use bevy::light::light_consts::lux;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use planet::{Planet, PlanetSpec};
use player::{Inventory, Player, PlayerPlugin, spawn_player};
use terrain::{PlanetRes, TerrainEdited, TerrainPlugin};

fn main() -> AppExit {
    let seed = std::env::var("MEGA_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1234);
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Megastructure: dig a moon".into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(ClearColor(Color::srgb(0.01, 0.01, 0.025)))
        .insert_resource(GlobalAmbientLight {
            brightness: 120.0,
            ..default()
        })
        .insert_resource(PlanetRes(Planet::new(PlanetSpec::starter_moon(seed))))
        .add_plugins((
            TerrainPlugin,
            PlayerPlugin,
            factory::FactoryPlugin,
            hud::HudPlugin,
        ))
        .add_systems(Startup, setup)
        .add_systems(PostStartup, demo_factory)
        .add_systems(Update, auto_screenshot)
        .run()
}

/// Where the player starts: mid-latitudes, away from the icy poles.
const SPAWN_DIR: Vec3 = Vec3::new(0.45, 0.55, 0.70);

fn setup(
    mut commands: Commands,
    mut planet: ResMut<PlanetRes>,
    mut inventory: ResMut<Inventory>,
    mut edited: MessageWriter<TerrainEdited>,
) {
    // A low sun, so pits and craters cast long shadows.
    commands.spawn((
        DirectionalLight {
            illuminance: lux::FULL_DAYLIGHT * 0.8,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::default().looking_to(Vec3::new(-0.8, -0.35, -0.5), Vec3::Y),
    ));

    if std::env::var("MEGA_TOOL").as_deref() == Ok("scan") {
        commands.queue(|world: &mut World| {
            world.resource_mut::<player::Tool>().mode = player::ToolMode::Scan
        });
    }
    let view = std::env::var("MEGA_VIEW").unwrap_or_default();
    match view.as_str() {
        "orbit" => {
            dig_demo_pit(&mut planet, &mut inventory, &mut edited);
            let dir = SPAWN_DIR.normalize();
            let ground = planet.height_at_dir(dir.as_dvec3());
            spawn_player(&mut commands, &planet, dir, true, 1.6 * ground, 0.0);
            // spawn_player faces an arbitrary tangent direction; look at the centre.
            commands.queue(|world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    p.pitch = -1.45;
                }
            });
        }
        "rim" => {
            dig_demo_pit(&mut planet, &mut inventory, &mut edited);
            let pit = SPAWN_DIR.normalize();
            // Stand off to one side, up in the air, looking down into the pit.
            let side = pit.any_orthonormal_vector();
            let dir = (pit + side * (620.0 / planet.spec.radius)).normalize();
            spawn_player(&mut commands, &planet, dir, true, 220.0, -0.42);
            commands.queue(move |world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    let up = p.up();
                    let to_pit = pit - up * pit.dot(up);
                    p.forward = to_pit.normalize();
                }
            });
        }
        "prospect" => {
            let target = planet
                .spec
                .deposits
                .iter()
                .filter(|d| d.kind == planet::OreKind::Iron && d.radius > 6.0)
                // On the sunlit side.
                .filter(|d| {
                    d.centre
                        .normalize()
                        .dot(Vec3::new(0.8, 0.35, 0.5).normalize())
                        > 0.3
                })
                .min_by(|a, b| a.top_depth.total_cmp(&b.top_depth))
                .map(|d| d.centre.normalize())
                .unwrap_or(SPAWN_DIR.normalize());
            let side = target.any_orthonormal_vector();
            let dir = (target + side * (35.0 / planet.spec.radius)).normalize();
            spawn_player(&mut commands, &planet, dir, true, 14.0, -0.55);
            commands.queue(move |world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    let up = p.up();
                    p.forward = (target - up * target.dot(up)).normalize();
                }
                world.resource_mut::<player::Tool>().mode = player::ToolMode::Scan;
            });
        }
        "factory" => {
            let target = demo_deposit_dir(&planet);
            let side = target.any_orthonormal_vector();
            let back = target.cross(side);
            let dir = (target + (side * 14.0 - back * 40.0) / planet.spec.radius).normalize();
            spawn_player(&mut commands, &planet, dir, true, 22.0, -0.38);
            commands.queue(move |world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    let up = p.up();
                    let look_at = (target + side * 14.0 / 1000.0).normalize();
                    p.forward = (look_at - up * look_at.dot(up)).normalize();
                }
            });
        }
        _ => spawn_player(&mut commands, &planet, SPAWN_DIR, false, 0.5, 0.0),
    }
}

/// A shallow iron deposit on the sunlit side, for demo views.
fn demo_deposit_dir(planet: &PlanetRes) -> Vec3 {
    planet
        .spec
        .deposits
        .iter()
        .filter(|d| d.kind == planet::OreKind::Iron && d.radius > 6.0)
        .filter(|d| {
            d.centre
                .normalize()
                .dot(Vec3::new(0.8, 0.35, 0.5).normalize())
                > 0.3
        })
        .min_by(|a, b| a.top_depth.total_cmp(&b.top_depth))
        .map(|d| d.centre.normalize())
        .unwrap_or(SPAWN_DIR.normalize())
}

/// For `MEGA_VIEW=factory`: drill -> smelter -> silo, already running.
fn demo_factory(
    mut commands: Commands,
    planet: Res<PlanetRes>,
    assets: Res<factory::MachineAssets>,
    mut fac: ResMut<factory::FactoryRes>,
) {
    if std::env::var("MEGA_VIEW").as_deref() != Ok("factory") {
        return;
    }
    let target = demo_deposit_dir(&planet);
    let side = target.any_orthonormal_vector();
    let r = planet.spec.radius;
    let spots = [
        target,
        (target + side * 14.0 / r).normalize(),
        (target + side * 28.0 / r).normalize(),
    ];
    let kinds = [
        factory::MachineKind::Drill,
        factory::MachineKind::Smelter,
        factory::MachineKind::Storage,
    ];
    let mut placed = Vec::new();
    for (dir, kind) in spots.into_iter().zip(kinds) {
        let (e, node) =
            factory::spawn_machine(&mut commands, &assets, &mut fac, &planet, kind, dir * r);
        let ground = dir * planet.height_at_dir(dir.as_dvec3());
        placed.push((e, Transform::from_translation(ground), node));
    }
    for w in placed.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if let Some(edge) = fac.connect(a.2, b.2, factory::CONVEYOR_CAPACITY) {
            factory::spawn_conveyor(
                &mut commands,
                &assets,
                edge,
                (a.0, factory::port(&a.1)),
                (b.0, factory::port(&b.1)),
            );
        }
    }
}

/// Digs a deep stepped pit at the spawn point, down to the mantle, to show
/// off the layers.
fn dig_demo_pit(
    planet: &mut PlanetRes,
    inventory: &mut Inventory,
    edited: &mut MessageWriter<TerrainEdited>,
) {
    let dir = SPAWN_DIR.normalize();
    for (radius, depth) in [(45.0, 30.0), (22.0, 80.0), (10.0, 340.0)] {
        let centre = dir * planet.height_at_dir(dir.as_dvec3());
        let r = planet.dig(centre, radius, depth);
        inventory.0.add_all(&r.mined);
        edited.write(TerrainEdited {
            dir: r.affected_dir,
            angle: r.affected_angle,
        });
    }
}

fn auto_screenshot(
    mut commands: Commands,
    mut frame: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(path) = std::env::var("MEGA_SCREENSHOT") else {
        return;
    };
    *frame += 1;
    if *frame == 120 {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path));
    }
    if *frame == 160 {
        exit.write(AppExit::Success);
    }
}
