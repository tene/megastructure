//! Megastructure: dig a moon, together.
//!
//! `megastructure` hosts a game that others on the same network can join;
//! `megastructure join` finds one and joins it; `megastructure join ADDRESS`
//! joins a host directly; `megastructure solo` turns networking off.
//!
//! Environment variables (handy for testing and screenshots):
//! - `MEGA_SEED`: world seed (default 1234).
//! - `MEGA_VIEW`: `walk` (default), `rim` (a pre-dug pit, seen from above)
//!   `orbit` (the whole moon), `prospect` (scanner out, above rust-stained
//!   ground over a shallow iron deposit) or `factory` (a drill on that
//!   deposit feeding a smelter and a silo), `swarm` (above a new swarm
//!   hub), `core` (over a swarm pit that has reached the molten core, with
//!   a mass driver) or `dyson` (the same, looking up at the sun).
//! - `MEGA_MILESTONE=n` starts with n goals reached; `MEGA_LAUNCHED=kg`
//!   starts with that much of the Dyson swarm built.
//! - `MEGA_TOOL`: `scan` to start with the scanner out.
//! - `MEGA_TIME_SCALE`: run the world this many times faster.
//! - `MEGA_SCREENSHOT`: save a screenshot to this path after the world has
//!   loaded, then quit.

mod compass;
mod core;
mod factory;
mod hud;
mod net;
mod palette;
mod player;
mod power;
mod progress;
mod save;
mod sky;
mod swarm;
mod terrain;
mod travel;
mod unmake;

use bevy::light::light_consts::lux;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy_replicon::prelude::*;
use net::{GameState, LocalId, Role};
use player::{Inventory, Player, PlayerPlugin, spawn_player};
use terrain::{PlanetRes, TerrainEdited, TerrainLog, TerrainOp, TerrainPlugin, edit_terrain};

fn main() -> AppExit {
    let mut seed = std::env::var("MEGA_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1234);
    let (slot, loaded, args) = match save::SaveSlot::from_args() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            return AppExit::error();
        }
    };
    let launch = match net::Launch::from_args(&args) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return AppExit::error();
        }
    };
    let mut app = App::new();
    // Only a game that runs the world saves it; joining plays the host's.
    if matches!(launch, net::Launch::Host | net::Launch::Solo) {
        if let Some(save) = loaded {
            seed = save.seed;
            app.insert_resource(save::PendingLoad(save));
        }
        app.insert_resource(slot);
    }
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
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
    .add_plugins((
        net::NetPlugin { launch, seed },
        TerrainPlugin,
        PlayerPlugin,
        factory::FactoryPlugin,
        swarm::SwarmPlugin,
        hud::HudPlugin,
        compass::CompassPlugin,
        core::CorePlugin,
        progress::ProgressPlugin,
        power::PowerPlugin,
        sky::SkyPlugin,
        save::SavePlugin,
        travel::TravelPlugin,
        unmake::UnmakePlugin,
    ))
    .add_systems(Startup, spawn_sun)
    .add_systems(
        OnEnter(GameState::Playing),
        (
            setup,
            demo_factory
                .run_if(net::is_authority)
                .run_if(not(resource_exists::<save::PendingLoad>)),
        )
            .chain(),
    )
    .add_systems(
        Update,
        (auto_screenshot, test_actions).run_if(in_state(GameState::Playing)),
    )
    .run()
}

/// Where the player starts: mid-latitudes, away from the icy poles.
const SPAWN_DIR: Vec3 = Vec3::new(0.45, 0.55, 0.70);

/// A low sun, so pits and craters cast long shadows.
fn spawn_sun(mut commands: Commands, mut time: ResMut<Time<Virtual>>) {
    // MEGA_TIME_SCALE=20 runs the world 20 times faster, to watch swarms.
    if let Some(k) = std::env::var("MEGA_TIME_SCALE")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|k| *k > 0.0)
    {
        time.set_relative_speed(k);
        time.set_max_delta(std::time::Duration::from_secs_f32(0.25 * k.max(1.0)));
    }
    commands.spawn((
        DirectionalLight {
            illuminance: lux::FULL_DAYLIGHT * 0.8,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::default().looking_to(-sky::sun_dir_at(0.0), Vec3::Y),
    ));
}

/// Puts the player in the world once it has loaded (straight away when
/// hosting; when the host's world arrives when joining).
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn setup(
    mut commands: Commands,
    mut planet: ResMut<PlanetRes>,
    mut inventory: ResMut<Inventory>,
    mut log: ResMut<TerrainLog>,
    mut edited: MessageWriter<TerrainEdited>,
    role: Res<Role>,
    id: Res<LocalId>,
) {
    let joined = *role == Role::Client;
    let view = std::env::var("MEGA_VIEW").unwrap_or_default();
    if joined && !matches!(view.as_str(), "factory" | "swarm" | "core" | "dyson") {
        // Near the host's start, a few metres apart from everyone else.
        let up = SPAWN_DIR.normalize();
        let side = up.any_orthonormal_vector();
        let turn = Quat::from_axis_angle(up, (id.0 % 360) as f32 * 0.01745);
        let dir = (up + turn * side * (6.0 / planet.spec.radius)).normalize();
        spawn_player(&mut commands, &planet, dir, false, 0.5, 0.0);
        return;
    }

    if std::env::var("MEGA_TOOL").as_deref() == Ok("scan") {
        commands.queue(|world: &mut World| {
            world.resource_mut::<player::Tool>().mode = player::ToolMode::Scan
        });
    }
    match view.as_str() {
        "core" => {
            // High over the pit, looking down at the melt.
            let hub = SPAWN_DIR.normalize();
            let side = hub.any_orthonormal_vector();
            let dir = (hub + side * (120.0 / planet.spec.radius)).normalize();
            spawn_player(&mut commands, &planet, dir, true, 150.0, -1.2);
            commands.queue(move |world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    let up = p.up();
                    p.forward = (hub - up * hub.dot(up)).normalize();
                }
            });
        }
        "swarm" => {
            // Up and off to one side of the hub at the spawn point.
            let hub = SPAWN_DIR.normalize();
            let side = hub.any_orthonormal_vector();
            let dir = (hub + side * (150.0 / planet.spec.radius)).normalize();
            spawn_player(&mut commands, &planet, dir, true, 90.0, -0.55);
            commands.queue(move |world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    let up = p.up();
                    p.forward = (hub - up * hub.dot(up)).normalize();
                }
            });
        }
        "dyson" => {
            // Where the sun is low in the sky, looking at it and the swarm
            // around it over the horizon.
            let sun = sky::Sun::starting().dir;
            let side = sun.cross(SPAWN_DIR).normalize();
            let dir = (sun * 0.2 + side.cross(sun) * 0.98).normalize();
            spawn_player(&mut commands, &planet, dir, true, 30.0, 0.0);
            commands.queue(move |world: &mut World| {
                let mut q = world.query::<&mut Player>();
                if let Ok(mut p) = q.single_mut(world) {
                    let up = p.up();
                    let sun = sky::Sun::starting().dir;
                    p.forward = (sun - up * sun.dot(up)).normalize();
                    p.pitch = sun.dot(up).asin() - 0.2;
                }
            });
        }
        "orbit" => {
            dig_demo_pit(&mut planet, &mut inventory, &mut log, &mut edited);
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
            dig_demo_pit(&mut planet, &mut inventory, &mut log, &mut edited);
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
            // A joining player stands in front, where the host can see them.
            let away = if joined { 25.0 } else { 40.0 };
            let dir = (target + (side * 14.0 - back * away) / planet.spec.radius).normalize();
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

/// For `MEGA_VIEW=factory`: drill -> smelter -> assembler -> silo, already
/// running.
fn demo_factory(
    mut commands: Commands,
    planet: Res<PlanetRes>,
    mut fac: ResMut<factory::FactoryRes>,
) {
    let view = std::env::var("MEGA_VIEW").unwrap_or_default();
    if view == "swarm" || view == "core" || view == "dyson" {
        let dir = SPAWN_DIR.normalize();
        let (_, hub) = factory::spawn_machine(
            &mut commands,
            &mut fac,
            &planet,
            terrain::STARTER,
            factory::MachineKind::Hub,
            dir * planet.spec.radius,
        );
        if std::env::var("MEGA_TEST").as_deref() == Ok("upgrade") {
            // As if belted in: enough for a few upgrade levels.
            if let Some(n) = fac.node_mut(hub) {
                n.input.add(flow::Item::IronIngot, 20_000.0);
                n.input.add(flow::Item::Titanium, 5_000.0);
            }
        }
        if view != "swarm" {
            // A mass driver on the rim, ready to launch what the swarm pumps.
            let side = dir.any_orthonormal_vector();
            // Outside the pit's rim, once it reaches the core.
            let at = (dir + side * (470.0 / planet.spec.radius)).normalize();
            factory::spawn_machine(
                &mut commands,
                &mut fac,
                &planet,
                terrain::STARTER,
                factory::MachineKind::Driver,
                at * planet.spec.radius,
            );
            // A pit already down to the melt (the first hub's excavation
            // is number 0).
            let op = TerrainOp::Excavate {
                id: 0,
                centre: dir.into(),
                radius: 60.0,
                floor: 0.0,
            };
            commands.queue(move |world: &mut World| {
                world.resource_scope(|world, mut planet: Mut<PlanetRes>| {
                    world.resource_scope(|world, mut log: Mut<TerrainLog>| {
                        let mut edited = world.resource_mut::<Messages<TerrainEdited>>();
                        let r = op.apply(planet.body_mut(terrain::STARTER));
                        log.push(terrain::STARTER, op);
                        edited.write(TerrainEdited {
                            rescale: 1.0,
                            body: terrain::STARTER,
                            dir: r.affected_dir,
                            angle: r.affected_angle,
                        });
                    });
                });
            });
        }
        return;
    }
    if view != "factory" {
        return;
    }
    let target = demo_deposit_dir(&planet);
    let side = target.any_orthonormal_vector();
    let r = planet.spec.radius;
    let spots = [
        target,
        (target + side * 14.0 / r).normalize(),
        (target + side * 28.0 / r).normalize(),
        (target + side * 42.0 / r).normalize(),
    ];
    let kinds = [
        factory::MachineKind::Drill,
        factory::MachineKind::Smelter,
        factory::MachineKind::Assembler,
        factory::MachineKind::Storage,
    ];
    let mut placed = Vec::new();
    for (dir, kind) in spots.into_iter().zip(kinds) {
        placed.push(factory::spawn_machine(
            &mut commands,
            &mut fac,
            &planet,
            terrain::STARTER,
            kind,
            dir * r,
        ));
    }
    // And a solar array and a battery bank beside the line.
    for (kind, along) in [
        (factory::MachineKind::Solar, 14.0),
        (factory::MachineKind::Battery, 28.0),
    ] {
        factory::spawn_machine(
            &mut commands,
            &mut fac,
            &planet,
            terrain::STARTER,
            kind,
            (target + (side * along + target.cross(side) * 12.0) / r).normalize() * r,
        );
    }
    for w in placed.windows(2) {
        let (a, b) = (w[0], w[1]);
        if let Some(edge) = fac.connect(a.1, b.1, factory::CONVEYOR_CAPACITY) {
            factory::spawn_conveyor(&mut commands, edge, terrain::STARTER, a.0, b.0);
        }
    }
}

/// Digs a deep stepped pit at the spawn point, down to the mantle, to show
/// off the layers.
fn dig_demo_pit(
    planet: &mut PlanetRes,
    inventory: &mut Inventory,
    log: &mut TerrainLog,
    edited: &mut MessageWriter<TerrainEdited>,
) {
    let dir = SPAWN_DIR.normalize();
    for (radius, depth) in [(45.0, 30.0), (22.0, 80.0), (10.0, 340.0)] {
        let centre = dir * planet.height_at_dir(dir.as_dvec3());
        let op = TerrainOp::Dig {
            centre: centre.into(),
            radius,
            depth,
        };
        let r = edit_terrain(planet, terrain::STARTER, log, edited, op);
        inventory.0.add_all(&r.mined);
    }
}

/// For `MEGA_TEST=actions`: after a moment, dig a hole and build a silo
/// beside it in front of the player, the same way clicks do, to test
/// requests to the host.
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn test_actions(
    mut commands: Commands,
    mut frame: Local<u32>,
    players: Query<&Player>,
    mut planet: ResMut<PlanetRes>,
    mut fac: ResMut<factory::FactoryRes>,
    mut pad: Local<Option<(Entity, flow::NodeId)>>,
    mut log: ResMut<terrain::TerrainLog>,
    mut edited: MessageWriter<TerrainEdited>,
) {
    let test = std::env::var("MEGA_TEST").unwrap_or_default();
    if test == "unmake" {
        // With MEGA_VIEW=core: pump the whole core out at once, so the
        // swarm starts taking the moon apart (start with MEGA_LAUNCHED set,
        // so the swarm has power to spare).
        *frame += 1;
        if *frame == 30 {
            terrain::edit_terrain(
                &mut planet,
                terrain::STARTER,
                &mut log,
                &mut edited,
                TerrainOp::TapCore { id: 0, kg: 1e15 },
            );
        }
        return;
    }
    if test == "remove" {
        // A silo in front of the player and a battery bank beside it; the
        // bank is removed and its parts go back into the silo.
        *frame += 1;
        let Ok(p) = players.single() else { return };
        if *frame == 20 {
            factory::spawn_machine(
                &mut commands,
                &mut fac,
                &planet,
                planet.here,
                factory::MachineKind::Storage,
                p.pos + p.forward * 7.0,
            );
            let (e, _) = factory::spawn_machine(
                &mut commands,
                &mut fac,
                &planet,
                planet.here,
                factory::MachineKind::Battery,
                p.pos + p.right() * 12.0,
            );
            *pad = Some((e, flow::NodeId(0)));
        }
        if *frame == 40
            && let Some((e, _)) = *pad
        {
            commands.client_trigger(net::RemoveRequest { machine: e });
        }
        return;
    }
    if test == "beam" {
        // A power receiver in front of the player (start with
        // MEGA_LAUNCHED set to have a swarm to beam from).
        *frame += 1;
        let Ok(p) = players.single() else { return };
        if *frame == 20 {
            factory::spawn_machine(
                &mut commands,
                &mut fac,
                &planet,
                planet.here,
                factory::MachineKind::Receiver,
                p.pos + p.forward * 9.0,
            );
        }
        return;
    }
    if test == "auto" {
        // A full automatic pad beside the player: it ships when the window
        // opens.
        *frame += 1;
        let Ok(p) = players.single() else { return };
        if *frame == 20 {
            let at = p.pos + p.forward * 7.0;
            let (e, node) = factory::spawn_machine(
                &mut commands,
                &mut fac,
                &planet,
                planet.here,
                factory::MachineKind::Pad,
                at,
            );
            if let Some(n) = fac.node_mut(node) {
                n.input.add(flow::Item::Water, factory::PAD_WATER);
                n.input
                    .add(flow::Item::Titanium, factory::PAD_HOLD - factory::PAD_WATER);
            }
            commands.entity(e).insert(travel::AutoLaunch::default());
        }
        return;
    }
    if test == "travel" {
        // A full launch pad beside the player, then fly.
        *frame += 1;
        let Ok(p) = players.single() else { return };
        if *frame == 20 {
            let at = p.pos + p.right() * 12.0;
            let (e, node) = factory::spawn_machine(
                &mut commands,
                &mut fac,
                &planet,
                planet.here,
                factory::MachineKind::Pad,
                at,
            );
            if let Some(n) = fac.node_mut(node) {
                n.input.add(flow::Item::Water, 4_000.0);
                n.input.add(flow::Item::IronIngot, 1_500.0);
            }
            *pad = Some((e, node));
        }
        // Ship the ingots on their own, then refuel and fly after them.
        if *frame == 40
            && let Some((e, _)) = *pad
        {
            commands.client_trigger(travel::TravelRequest {
                pad: e,
                crewed: false,
            });
        }
        if *frame == 50
            && let Some((_, node)) = *pad
            && let Some(n) = fac.node_mut(node)
        {
            n.input.add(flow::Item::Water, 3_000.0);
        }
        if *frame == 60
            && let Some((e, _)) = *pad
        {
            commands.client_trigger(travel::TravelRequest {
                pad: e,
                crewed: true,
            });
        }
        return;
    }
    if test != "actions" {
        return;
    }
    *frame += 1;
    let Ok(p) = players.single() else { return };
    let ahead = p.pos + p.forward * 14.0;
    let side = p.pos + p.forward * 14.0 + p.right() * 9.0;
    if (30..40).contains(&*frame) {
        commands.client_trigger(net::DigRequest {
            target: ahead.into(),
            radius: 4.0,
            dump: false,
            body: planet.here,
        });
    }
    if *frame == 45 {
        commands.client_trigger(net::BuildRequest {
            kind: factory::MachineKind::Storage,
            point: side.into(),
            body: planet.here,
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
    // MEGA_SCREENSHOT_FRAME=n waits longer before the shot.
    let at = std::env::var("MEGA_SCREENSHOT_FRAME")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120u32);
    *frame += 1;
    if *frame == at {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path));
    }
    if *frame == at + 40 {
        exit.write(AppExit::Success);
    }
}
