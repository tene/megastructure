//! Machines on the terrain: drills that really dig, smelters, storage silos
//! and conveyors between them. The material flow itself is the `flow` crate;
//! this module places machines, drives the drills, and draws everything.

use crate::net::{
    self, BuildRequest, GameState, LinkRequest, RecipeRequest, RemoveRequest, is_authority,
};
use crate::palette;
use crate::player::{Player, Tool, ToolMode};
use crate::progress::Progress;
use crate::terrain::{
    BodyId, OnBody, PlanetRes, TerrainEdited, TerrainLog, TerrainOp, edit_terrain,
};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use bevy_replicon::prelude::*;
use flow::{EdgeId, Factory, Item, NodeId};
use planet::Resource;
use serde::{Deserialize, Serialize};
use std::f32::consts::FRAC_PI_2;
use std::fmt::Write;

/// Simulation rate for the factory and drills.
const FACTORY_HZ: f64 = 20.0;
/// Conveyor capacity, kg/s.
pub const CONVEYOR_CAPACITY: f64 = 600.0;
/// What a launch pad's ship can be loaded with, kg: water for propellant
/// and anything else as cargo. It unloads into a buffer as big.
pub const PAD_HOLD: f64 = 10_000.0;
/// Room a pad keeps for water, so cargo can't crowd out the propellant to
/// fly it: enough for a full load in a launch window.
pub const PAD_WATER: f64 = 1_500.0;
/// A drill digs one step this often, seconds.
const DRILL_INTERVAL: f32 = 1.0;
const DRILL_RADIUS: f32 = 2.0;
const DRILL_STEP: f32 = 0.2;
/// How deep a drill can follow ore below where it was built.
const DRILL_MAX_DEPTH: f32 = 40.0;
const DRILL_HOPPER: f64 = 20_000.0;
const STORAGE_CAPACITY: f64 = 5.0e6;
/// Ore a swarm hub holds for the factory, kg.
pub const HUB_HOPPER: f64 = 200_000.0;
/// What a hub holds of upgrade materials waiting to be spent, kg.
const HUB_INPUT: f64 = 50_000.0;
/// Machines are picked within this distance of their centre.
const PICK_RADIUS: f32 = 3.0;
/// Height of conveyor attachment points above a machine's base.
const PORT_HEIGHT: f32 = 1.6;

pub struct FactoryPlugin;

impl Plugin for FactoryPlugin {
    fn build(&self, app: &mut App) {
        let playing = in_state(GameState::Playing);
        app.insert_resource(FactoryRes(Factory::new()))
            .insert_resource(Time::<Fixed>::from_hz(FACTORY_HZ))
            .init_resource::<FactoryStats>()
            .init_resource::<HoverInfo>()
            .init_gizmo_group::<FlowGizmos>()
            .add_observer(on_build)
            .add_observer(on_link)
            .add_observer(on_remove)
            .add_observer(on_recipe)
            .add_systems(Startup, setup_assets)
            .add_systems(
                FixedUpdate,
                (run_drills, tick_factory, publish_status)
                    .chain()
                    .run_if(is_authority)
                    .run_if(playing.clone()),
            )
            .add_systems(
                Update,
                (
                    dress_machines,
                    dress_conveyors,
                    show_this_body,
                    follow_placed,
                    (hover, build_input, draw_previews).run_if(playing),
                    draw_conveyor_flow,
                    draw_launches,
                    track_sun,
                )
                    .chain()
                    .run_if(resource_exists::<PlanetRes>),
            );
    }
}

/// Gizmos for material on belts: unlike tool markers, these are hidden by
/// terrain and machines.
#[derive(Default, Reflect, GizmoConfigGroup)]
struct FlowGizmos;

/// The material flow simulation. Only the host runs it.
#[derive(Resource, Deref, DerefMut)]
pub struct FactoryRes(pub Factory);

/// Host-side running totals.
#[derive(Resource, Default)]
pub struct FactoryStats {
    /// Waste rock the drills have dug, kg.
    pub tailings: f64,
}

/// What the cursor is on, for the HUD.
#[derive(Resource, Default)]
pub struct HoverInfo(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MachineKind {
    Drill,
    Smelter,
    /// Makes parts from ingots, one recipe at a time.
    Assembler,
    Storage,
    /// Home of a robot swarm that digs its own pit.
    Hub,
    /// Throws core metal into solar orbit.
    Driver,
    /// A much bigger launcher (a Lofstrom launch loop).
    Loop,
    /// Makes power while the sun is up.
    Solar,
    /// Iron-air batteries: store power by day for the night.
    Battery,
    /// A rocket pad: belt water in for propellant, then fly to the other
    /// moon.
    Pad,
    /// A rectenna: takes power beamed down from the Dyson swarm.
    Receiver,
}

impl MachineKind {
    pub fn name(self) -> &'static str {
        match self {
            MachineKind::Drill => "Drill",
            MachineKind::Smelter => "Smelter",
            MachineKind::Assembler => "Assembler",
            MachineKind::Storage => "Storage silo",
            MachineKind::Hub => "Swarm hub",
            MachineKind::Driver => "Mass driver",
            MachineKind::Loop => "Launch loop",
            MachineKind::Solar => "Solar array",
            MachineKind::Battery => "Battery bank",
            MachineKind::Pad => "Launch pad",
            MachineKind::Receiver => "Power receiver",
        }
    }

    /// The key that picks it for building.
    pub fn key(self) -> char {
        match self {
            MachineKind::Drill => '3',
            MachineKind::Smelter => '4',
            MachineKind::Assembler => '0',
            MachineKind::Storage => '5',
            MachineKind::Hub => '7',
            MachineKind::Driver => '8',
            MachineKind::Loop => '9',
            MachineKind::Solar => 'P',
            MachineKind::Battery => 'B',
            MachineKind::Pad => 'L',
            MachineKind::Receiver => 'G',
        }
    }
}

/// A machine. Replicated; everything else a peer needs to draw it comes
/// from [`Placed`].
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Machine {
    pub kind: MachineKind,
}

/// Where a machine stands: a point on the ground. Replicated.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Placed {
    pub pos: [f32; 3],
}

impl Placed {
    pub fn pos(&self) -> Vec3 {
        Vec3::from(self.pos)
    }
}

/// The machine's readout for the HUD, written by the host. Replicated.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineStatus(pub String);

/// Host only: the machine's node in the flow simulation.
#[derive(Component, Clone, Copy)]
pub struct Node(pub NodeId);

/// Host only.
#[derive(Component)]
pub struct Drill {
    /// Surface direction the drill digs down along.
    pub(crate) dir: Vec3,
    /// Ground radius where it was built.
    pub(crate) built_at: f32,
    timer: f32,
    /// Ore fraction of the last step, by item.
    last_grade: Option<(Item, f64)>,
    status: &'static str,
}

impl Drill {
    /// A drill as it was saved.
    pub(crate) fn restored(dir: Vec3, built_at: f32) -> Self {
        Self {
            dir,
            built_at,
            timer: 0.0,
            last_grade: None,
            status: "Starting",
        }
    }
}

/// A conveyor between two machines. Replicated.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Conveyor {
    #[entities]
    pub from: Entity,
    #[entities]
    pub to: Entity,
}

/// What a conveyor is carrying, written by the host. Replicated.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConveyorFlow {
    /// kg/s.
    pub rate: f32,
    /// Index into [`Item::ALL`] of what went by last.
    pub item: Option<u8>,
}

/// Host only: the conveyor's edge in the flow simulation.
#[derive(Component, Clone, Copy)]
pub struct ConveyorEdge(pub EdgeId);

/// Marks a machine whose meshes have been spawned.
#[derive(Component)]
struct Dressed;

#[derive(Resource)]
pub struct MachineAssets {
    mats: [Handle<StandardMaterial>; 9],
    cube: Handle<Mesh>,
    cylinder: Handle<Mesh>,
}

fn setup_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mat = |c: Color| StandardMaterial {
        base_color: c,
        perceptual_roughness: 0.6,
        ..default()
    };
    commands.insert_resource(MachineAssets {
        mats: [
            materials.add(mat(Color::srgb(0.95, 0.72, 0.12))), // drill yellow
            materials.add(mat(Color::srgb(0.80, 0.32, 0.18))), // smelter brick
            materials.add(mat(Color::srgb(0.20, 0.62, 0.62))), // storage teal
            materials.add(mat(Color::srgb(0.22, 0.22, 0.25))), // dark steel
            materials.add(mat(Color::srgb(0.12, 0.12, 0.14))), // conveyor belt
            materials.add(StandardMaterial {
                base_color: Color::srgb(0.55, 0.35, 0.95),
                emissive: LinearRgba::rgb(0.25, 0.12, 0.6),
                ..mat(Color::WHITE)
            }), // swarm violet
            materials.add(mat(Color::srgb(0.30, 0.55, 0.32))), // assembler green
            materials.add(StandardMaterial {
                base_color: Color::srgb(0.08, 0.14, 0.4),
                perceptual_roughness: 0.25,
                metallic: 0.3,
                ..default()
            }), // solar blue
            materials.add(mat(Color::srgb(0.92, 0.92, 0.9))),  // rocket white
        ],
        cube: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
        cylinder: meshes.add(Cylinder::new(0.5, 1.0)),
    });
}

/// Item a dug resource becomes, if it's ore.
pub fn ore_item(r: Resource) -> Option<Item> {
    match r {
        Resource::IronOre => Some(Item::IronOre),
        Resource::Ilmenite => Some(Item::Ilmenite),
        Resource::WaterIce => Some(Item::WaterIce),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn run_drills(
    time: Res<Time>,
    mut planet: ResMut<PlanetRes>,
    mut log: ResMut<TerrainLog>,
    mut factory: ResMut<FactoryRes>,
    mut stats: ResMut<FactoryStats>,
    mut drills: Query<(&Node, &mut Drill, &OnBody)>,
    mut edited: MessageWriter<TerrainEdited>,
    grid: Res<crate::power::Grid>,
) {
    for (node, mut d, body) in &mut drills {
        let dt = time.delta_secs() * grid.speed(body.0) as f32;
        d.timer -= dt;
        if d.timer > 0.0 {
            continue;
        }
        d.timer = DRILL_INTERVAL;
        if factory.source_space(node.0) < DRILL_HOPPER * 0.25 {
            d.status = "Hopper full";
            continue;
        }
        let ground = planet.body(body.0).height_at_dir(d.dir.as_dvec3());
        if d.built_at - ground >= DRILL_MAX_DEPTH {
            d.status = "At maximum depth";
            continue;
        }
        let op = TerrainOp::Shaft {
            centre: (d.dir * ground).into(),
            radius: DRILL_RADIUS,
            depth: DRILL_STEP,
        };
        let r = edit_terrain(&mut planet, body.0, &mut log, &mut edited, op);
        if r.samples_changed == 0 {
            d.status = "Can't dig deeper";
            continue;
        }
        let total = r.mined.total().max(1e-9);
        let mut best: Option<(Item, f64)> = None;
        for res in Resource::ALL {
            let kg = r.mined.get(res);
            // Regolith is worth keeping too: it's ~20% silicon.
            let keep = ore_item(res).or((res == Resource::Regolith).then_some(Item::Regolith));
            match keep {
                Some(item) => {
                    factory.inject(node.0, item, kg);
                    if kg > 0.0 && best.is_none_or(|(_, g)| kg / total > g) {
                        best = Some((item, kg / total));
                    }
                }
                None => stats.tailings += kg,
            }
        }
        d.last_grade = best;
        d.status = if best.is_some() {
            "Digging"
        } else {
            "Digging (barren rock)"
        };
    }
}

/// Host: runs the factory. Each machine runs at its own moon's grid speed
/// (set by the power balance).
fn tick_factory(time: Res<Time>, mut factory: ResMut<FactoryRes>) {
    factory.tick(time.delta_secs_f64());
}

fn surface_frame(pos: Vec3) -> Transform {
    Transform::from_translation(pos)
        .with_rotation(Quat::from_rotation_arc(Vec3::Y, pos.normalize()))
}

/// Host: adds a machine to the world and the factory.
pub fn spawn_machine(
    commands: &mut Commands,
    factory: &mut Factory,
    planet: &PlanetRes,
    body: BodyId,
    kind: MachineKind,
    point: Vec3,
) -> (Entity, NodeId) {
    let up = point.normalize();
    let pos = up * planet.body(body).height_at_dir(up.as_dvec3());
    let node = match kind {
        MachineKind::Drill => factory.source(DRILL_HOPPER),
        MachineKind::Smelter => factory.smelter(),
        MachineKind::Assembler => factory.assembler(),
        MachineKind::Storage => factory.storage(STORAGE_CAPACITY),
        // Ore out; ingots and titanium in, for upgrades.
        MachineKind::Hub => {
            factory.depot(&[Item::IronIngot, Item::Titanium], HUB_INPUT, HUB_HOPPER)
        }
        // Anything in, to fly; what arrives comes out.
        MachineKind::Pad => {
            let n = factory.depot(&Item::ALL, PAD_HOLD, PAD_HOLD);
            if let Some(node) = factory.node_mut(n) {
                node.reserve = Some((Item::Water, PAD_WATER));
            }
            n
        }
        // Launchers draw core metal from the team inventory, not belts.
        MachineKind::Driver
        | MachineKind::Loop
        | MachineKind::Solar
        | MachineKind::Battery
        | MachineKind::Receiver => factory.storage(0.0),
    };
    let mut e = commands.spawn((
        Machine { kind },
        Placed { pos: pos.into() },
        MachineStatus::default(),
        Node(node),
        OnBody(body),
        Replicated,
    ));
    if kind == MachineKind::Drill {
        e.insert(Drill {
            dir: up,
            built_at: pos.length(),
            timer: 0.0,
            last_grade: None,
            status: "Starting",
        });
    }
    (e.id(), node)
}

/// Host: adds a conveyor to the world. The edge must already be in the
/// factory.
pub fn spawn_conveyor(
    commands: &mut Commands,
    edge: EdgeId,
    body: BodyId,
    from: Entity,
    to: Entity,
) {
    commands.spawn((
        Conveyor { from, to },
        ConveyorFlow::default(),
        ConveyorEdge(edge),
        OnBody(body),
        Replicated,
    ));
}

/// Everyone: shows only what's on the body this player is on. Everything
/// is placed relative to its own body's centre, so things on other bodies
/// would otherwise appear here.
pub fn show_this_body(planet: Res<PlanetRes>, mut things: Query<(&OnBody, &mut Visibility)>) {
    for (b, mut v) in &mut things {
        v.set_if_neq(if b.0 == planet.here {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

/// Everyone: gives new machines their meshes.
fn dress_machines(
    mut commands: Commands,
    assets: Res<MachineAssets>,
    machines: Query<(Entity, &Machine, &Placed), Without<Dressed>>,
) {
    for (e, m, placed) in &machines {
        let part = |mesh: &Handle<Mesh>, mat: usize, pos: Vec3, scale: Vec3| {
            (
                Mesh3d(mesh.clone()),
                MeshMaterial3d(assets.mats[mat].clone()),
                Transform::from_translation(pos).with_scale(scale),
            )
        };
        let mut e = commands.entity(e);
        e.insert((surface_frame(placed.pos()), Visibility::default(), Dressed));
        match m.kind {
            MachineKind::Drill => {
                e.with_children(|c| {
                    // Four legs straddling the hole, a deck, and a derrick.
                    for (x, z) in [(-2.2, -2.2), (2.2, -2.2), (-2.2, 2.2), (2.2, 2.2)] {
                        c.spawn(part(
                            &assets.cube,
                            3,
                            Vec3::new(x, 1.0, z),
                            Vec3::new(0.3, 2.6, 0.3),
                        ));
                    }
                    c.spawn(part(
                        &assets.cube,
                        0,
                        Vec3::new(0.0, 2.4, 0.0),
                        Vec3::new(5.0, 0.4, 5.0),
                    ));
                    c.spawn(part(
                        &assets.cube,
                        0,
                        Vec3::new(0.0, 5.0, 0.0),
                        Vec3::new(0.8, 5.0, 0.8),
                    ));
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(1.6, 3.2, 1.6),
                        Vec3::new(1.4, 1.2, 1.4),
                    ));
                });
            }
            MachineKind::Pad => {
                e.with_children(|c| {
                    // A round pad, a tank, and a squat rocket on four legs.
                    c.spawn(part(
                        &assets.cylinder,
                        3,
                        Vec3::new(0.0, 0.2, 0.0),
                        Vec3::new(7.0, 0.4, 7.0),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        2,
                        Vec3::new(3.0, 1.4, -2.6),
                        Vec3::new(1.6, 2.4, 1.6),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        8,
                        Vec3::new(0.0, 3.4, 0.0),
                        Vec3::new(2.0, 5.0, 2.0),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        8,
                        Vec3::new(0.0, 6.4, 0.0),
                        Vec3::new(1.3, 1.0, 1.3),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        0,
                        Vec3::new(0.0, 7.1, 0.0),
                        Vec3::new(0.6, 0.4, 0.6),
                    ));
                    for (x, z) in [(1.4, 0.0), (-1.4, 0.0), (0.0, 1.4), (0.0, -1.4)] {
                        c.spawn(part(
                            &assets.cube,
                            3,
                            Vec3::new(x, 1.2, z),
                            Vec3::new(0.25, 2.0, 0.25),
                        ));
                    }
                });
            }
            MachineKind::Assembler => {
                e.with_children(|c| {
                    // A long low hall with a gantry over it.
                    c.spawn(part(
                        &assets.cube,
                        6,
                        Vec3::new(0.0, 1.1, 0.0),
                        Vec3::new(4.4, 2.2, 3.0),
                    ));
                    for x in [-1.8, 1.8] {
                        c.spawn(part(
                            &assets.cube,
                            3,
                            Vec3::new(x, 2.9, 0.0),
                            Vec3::new(0.3, 1.4, 0.3),
                        ));
                    }
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(0.0, 3.6, 0.0),
                        Vec3::new(4.0, 0.3, 0.5),
                    ));
                });
            }
            MachineKind::Smelter => {
                e.with_children(|c| {
                    c.spawn(part(
                        &assets.cube,
                        1,
                        Vec3::new(0.0, 1.3, 0.0),
                        Vec3::new(4.0, 2.6, 3.2),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        3,
                        Vec3::new(1.2, 3.6, 0.8),
                        Vec3::new(0.8, 3.0, 0.8),
                    ));
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(-1.0, 2.9, 0.0),
                        Vec3::new(1.2, 0.6, 2.0),
                    ));
                });
            }
            MachineKind::Hub => {
                e.with_children(|c| {
                    // A squat landing pad with a glowing core and mast.
                    c.spawn(part(
                        &assets.cylinder,
                        3,
                        Vec3::new(0.0, 0.3, 0.0),
                        Vec3::new(6.0, 0.6, 6.0),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        5,
                        Vec3::new(0.0, 1.5, 0.0),
                        Vec3::new(2.4, 1.8, 2.4),
                    ));
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(0.0, 4.5, 0.0),
                        Vec3::new(0.25, 4.5, 0.25),
                    ));
                    c.spawn(part(
                        &assets.cube,
                        5,
                        Vec3::new(0.0, 6.9, 0.0),
                        Vec3::new(0.7, 0.4, 0.7),
                    ));
                });
            }
            MachineKind::Battery => {
                e.with_children(|c| {
                    // Two rows of cells on a plinth.
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(0.0, 0.2, 0.0),
                        Vec3::new(5.0, 0.4, 3.6),
                    ));
                    for x in [-1.6, 0.0, 1.6] {
                        for z in [-0.85, 0.85] {
                            c.spawn(part(
                                &assets.cube,
                                2,
                                Vec3::new(x, 1.2, z),
                                Vec3::new(1.2, 1.6, 1.3),
                            ));
                        }
                    }
                });
            }
            MachineKind::Receiver => {
                // A rectenna: a wide, low mesh of antennas on short legs,
                // with a beacon mast in the middle for the swarm to aim at.
                e.with_children(|c| {
                    c.spawn(part(
                        &assets.cylinder,
                        4,
                        Vec3::new(0.0, 0.9, 0.0),
                        Vec3::new(14.0, 0.12, 14.0),
                    ));
                    for ring in [3.0f32, 5.5] {
                        c.spawn(part(
                            &assets.cylinder,
                            3,
                            Vec3::new(0.0, 1.0, 0.0),
                            Vec3::new(ring * 2.0, 0.08, ring * 2.0),
                        ));
                        c.spawn(part(
                            &assets.cylinder,
                            4,
                            Vec3::new(0.0, 1.03, 0.0),
                            Vec3::new(ring * 2.0 - 0.6, 0.08, ring * 2.0 - 0.6),
                        ));
                    }
                    for k in 0..6 {
                        let a = k as f32 * std::f32::consts::TAU / 6.0;
                        c.spawn(part(
                            &assets.cube,
                            3,
                            Vec3::new(a.cos() * 6.0, 0.45, a.sin() * 6.0),
                            Vec3::new(0.3, 0.9, 0.3),
                        ));
                    }
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(0.0, 2.5, 0.0),
                        Vec3::new(0.3, 3.2, 0.3),
                    ));
                    c.spawn(part(
                        &assets.cube,
                        5,
                        Vec3::new(0.0, 4.2, 0.0),
                        Vec3::new(0.6, 0.6, 0.6),
                    ));
                });
            }
            MachineKind::Solar => {
                // A wide panel on a mast; `track_sun` turns it.
                e.with_children(|c| {
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(0.0, 1.4, 0.0),
                        Vec3::new(0.35, 2.8, 0.35),
                    ));
                    let panel = part(
                        &assets.cube,
                        7,
                        Vec3::new(0.0, 3.0, 0.0),
                        Vec3::new(6.0, 0.15, 4.0),
                    );
                    c.spawn((panel, SolarPanel));
                });
            }
            MachineKind::Driver | MachineKind::Loop => {
                let (len, thick, angle) = launcher_shape(m.kind);
                let dir = launch_dir_local(m.kind);
                let rail = Quat::from_rotation_x(-angle);
                e.with_children(|c| {
                    c.spawn(part(
                        &assets.cube,
                        3,
                        Vec3::new(0.0, thick * 0.5, 0.0),
                        Vec3::new(thick * 5.0, thick, thick * 5.0),
                    ));
                    let mut r = part(
                        &assets.cube,
                        3,
                        Vec3::Y * thick + dir * len * 0.5,
                        Vec3::new(thick, thick * 0.6, len),
                    );
                    r.2.rotation = rail;
                    c.spawn(r);
                    // Supports, and glowing coils along the rail.
                    for f in [0.35f32, 0.7] {
                        let top = Vec3::Y * thick + dir * len * f;
                        c.spawn(part(
                            &assets.cube,
                            3,
                            Vec3::new(0.0, top.y * 0.5, top.z),
                            Vec3::new(thick * 0.5, top.y, thick * 0.5),
                        ));
                    }
                    for i in 1..=6 {
                        let at = Vec3::Y * thick + dir * len * (i as f32 / 7.0);
                        let mut coil = part(
                            &assets.cylinder,
                            5,
                            at,
                            Vec3::new(thick * 2.0, thick * 0.4, thick * 2.0),
                        );
                        coil.2.rotation = rail * Quat::from_rotation_x(FRAC_PI_2);
                        c.spawn(coil);
                    }
                });
            }
            MachineKind::Storage => {
                e.with_children(|c| {
                    c.spawn(part(
                        &assets.cylinder,
                        2,
                        Vec3::new(0.0, 2.2, 0.0),
                        Vec3::new(3.6, 4.4, 3.6),
                    ));
                    c.spawn(part(
                        &assets.cylinder,
                        3,
                        Vec3::new(0.0, 4.6, 0.0),
                        Vec3::new(3.0, 0.4, 3.0),
                    ));
                });
            }
        }
    }
}

type MovedMachine = (Changed<Placed>, With<Dressed>, With<Machine>);
type DressedBelt = (With<Mesh3d>, Without<Machine>);

/// Everyone: moves machines (and their conveyors) whose ground moved, as
/// when a swarm lowers the pit floor under them.
fn follow_placed(
    mut machines: Query<(&Placed, &mut Transform), MovedMachine>,
    mut conveyors: Query<(&Conveyor, &mut Transform), DressedBelt>,
    placed: Query<&Placed>,
) {
    let mut moved = false;
    for (p, mut tf) in &mut machines {
        *tf = surface_frame(p.pos());
        moved = true;
    }
    if !moved {
        return;
    }
    for (c, mut tf) in &mut conveyors {
        if let (Ok(pa), Ok(pb)) = (placed.get(c.from), placed.get(c.to)) {
            *tf = belt_transform(port(pa.pos()), port(pb.pos()));
        }
    }
}

fn belt_transform(a: Vec3, b: Vec3) -> Transform {
    let mid = (a + b) * 0.5;
    Transform::from_translation(mid)
        .looking_to((b - a).normalize(), mid.normalize())
        .with_scale(Vec3::new(0.9, 0.25, a.distance(b)))
}

/// Where conveyors attach to a machine standing at `pos`.
pub fn port(pos: Vec3) -> Vec3 {
    pos + pos.normalize() * PORT_HEIGHT
}

/// Everyone: gives new conveyors a belt, once both ends have arrived.
fn dress_conveyors(
    mut commands: Commands,
    assets: Res<MachineAssets>,
    conveyors: Query<(Entity, &Conveyor), Without<Mesh3d>>,
    machines: Query<&Placed>,
) {
    for (e, c) in &conveyors {
        let (Ok(pa), Ok(pb)) = (machines.get(c.from), machines.get(c.to)) else {
            continue;
        };
        let tf = belt_transform(port(pa.pos()), port(pb.pos()));
        commands.entity(e).insert((
            Mesh3d(assets.cube.clone()),
            MeshMaterial3d(assets.mats[4].clone()),
            tf,
        ));
    }
}

/// Finds the machine the player is pointing at.
fn pick_machine(
    machines: &Query<(Entity, &Placed, &Machine, &OnBody)>,
    here: BodyId,
    eye: Vec3,
    dir: Vec3,
    reach: f32,
) -> Option<Entity> {
    let mut best: Option<(Entity, f32)> = None;
    for (e, placed, _, body) in machines.iter() {
        if body.0 != here {
            continue;
        }
        let p = placed.pos();
        let c = p + p.normalize() * 2.0;
        let along = (c - eye).dot(dir);
        if along < 0.0 || along > reach {
            continue;
        }
        let miss = (eye + dir * along).distance(c);
        if miss < PICK_RADIUS && best.is_none_or(|(_, d)| along < d) {
            best = Some((e, along));
        }
    }
    best.map(|(e, _)| e)
}

/// What a drill placed at `target` would dig through: the average grade of
/// each ore over its whole shaft, and how deep the ore starts.
fn drill_forecast(planet: &PlanetRes, target: Vec3, out: &mut String) {
    let up = target.normalize();
    let steps = DRILL_MAX_DEPTH as usize;
    let mut sum = [0.0f32; 3];
    let mut first = [None::<usize>; 3];
    for k in 0..steps {
        let p = target - up * (k as f32 + 0.5);
        let Some(mat) = planet.material_at_point(p) else {
            continue;
        };
        let o = planet.spec.ores_at(p / planet.scale(), mat);
        for (i, g) in [o.iron, o.ilmenite, o.ice].into_iter().enumerate() {
            sum[i] += g;
            if g > 0.05 && first[i].is_none() {
                first[i] = Some(k);
            }
        }
    }
    let _ = writeln!(out, "Drill here ({DRILL_MAX_DEPTH:.0} m shaft):");
    let mut any = false;
    for (i, kind) in planet::OreKind::ALL.into_iter().enumerate() {
        if let Some(start) = first[i] {
            any = true;
            let avg = sum[i] / steps as f32;
            let _ = writeln!(
                out,
                "  {:<10} avg {:>3.0}%, starts {start} m down",
                kind.name(),
                avg * 100.0
            );
        }
    }
    if !any {
        out.push_str("  no ore: barren rock\n");
    }
}

pub(crate) fn fmt_kg(kg: f64) -> String {
    crate::player::format_mass(kg.max(0.0))
}

/// Host: writes each machine's readout and each conveyor's load for
/// everyone's HUD, a few times a second.
#[allow(clippy::type_complexity)]
fn publish_status(
    mut tick: Local<u32>,
    planet: Res<PlanetRes>,
    factory: Res<FactoryRes>,
    mut machines: Query<(
        &Machine,
        &Placed,
        &Node,
        Option<&Drill>,
        &OnBody,
        Option<&crate::travel::AutoLaunch>,
        &mut MachineStatus,
    )>,
    mut conveyors: Query<(&ConveyorEdge, &mut ConveyorFlow)>,
    sun: Res<crate::sky::Sun>,
    beam: Res<crate::power::Beam>,
) {
    *tick += 1;
    for (edge, mut flow) in &mut conveyors {
        let Some(e) = factory.edge(edge.0) else {
            continue;
        };
        let new = ConveyorFlow {
            rate: e.rate as f32,
            item: e
                .last_item
                .and_then(|i| Item::ALL.iter().position(|&x| x == i))
                .map(|i| i as u8),
        };
        // Only send real changes.
        if (new.rate - flow.rate).abs() > 0.01 * CONVEYOR_CAPACITY as f32 || new.item != flow.item {
            *flow = new;
        }
    }
    if !(*tick).is_multiple_of(5) {
        return;
    }
    let suns: Vec<crate::sky::Sun> = (0..crate::terrain::BODY_COUNT)
        .map(|b| crate::sky::Sun::at(sun.t, b))
        .collect();
    for (m, placed, node, drill, body, auto, mut status) in &mut machines {
        let mut s = String::new();
        machine_status(
            &mut s,
            m.kind,
            placed.pos(),
            &suns[body.0 as usize],
            node.0,
            drill,
            &planet,
            body.0,
            &factory,
            auto,
            &beam,
        );
        if status.0 != s {
            status.0 = s;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn machine_status(
    s: &mut String,
    kind: MachineKind,
    pos: Vec3,
    sun: &crate::sky::Sun,
    id: NodeId,
    drill: Option<&Drill>,
    planets: &PlanetRes,
    body: BodyId,
    factory: &Factory,
    auto: Option<&crate::travel::AutoLaunch>,
    beam: &crate::power::Beam,
) {
    let Some(node) = factory.node(id) else {
        return;
    };
    let planet = planets.body(body);
    match kind {
        MachineKind::Pad => {
            crate::travel::describe(planets, sun.t, body, &node.input, &node.output, auto, s);
            return;
        }
        MachineKind::Hub => {
            let _ = writeln!(
                s,
                "  Ore hopper {} / {}",
                fmt_kg(node.output.total()),
                fmt_kg(HUB_HOPPER)
            );
            for (item, kg) in node.input.iter() {
                let _ = writeln!(s, "  Waiting to spend: {} {}", fmt_kg(kg), item.name());
            }
        }
        MachineKind::Drill => {
            if let Some(d) = drill {
                let depth = d.built_at - planet.height_at_dir(d.dir.as_dvec3());
                let _ = write!(
                    s,
                    "  {}  depth {depth:.1} / {DRILL_MAX_DEPTH:.0} m",
                    d.status
                );
                if let Some((item, g)) = d.last_grade {
                    let _ = write!(s, "  last step {} {:.0}%", item.name(), g * 100.0);
                }
                s.push('\n');
            }
            let _ = writeln!(
                s,
                "  Hopper {} / {}",
                fmt_kg(node.output.total()),
                fmt_kg(DRILL_HOPPER)
            );
        }
        MachineKind::Smelter | MachineKind::Assembler => {
            let selected = match &node.kind {
                flow::NodeKind::Converter { recipes, selected } => selected.map(|i| recipes[i]),
                _ => None,
            };
            match selected {
                Some(r) => {
                    let _ = writeln!(s, "  Recipe: {}   (R to change)", recipe_text(&r));
                }
                None => s.push_str("  Recipe: any it has input for   (R to change)\n"),
            }
            match node.active_recipe {
                Some(r) if node.produced_rate > 0.01 => {
                    let _ = writeln!(
                        s,
                        "  Making {}  {}/s",
                        r.output.name(),
                        fmt_kg(node.produced_rate)
                    );
                }
                _ if kind == MachineKind::Smelter => {
                    s.push_str("  Idle: feed it iron ore, ilmenite or ice\n")
                }
                _ => s.push_str("  Idle: feed it the recipe's inputs\n"),
            }
            for (item, kg) in node.input.iter() {
                let _ = writeln!(s, "    in  {:<12} {}", item.name(), fmt_kg(kg));
            }
            let _ = writeln!(
                s,
                "  In {}   Out {}",
                fmt_kg(node.input.total()),
                fmt_kg(node.output.total())
            );
        }
        MachineKind::Battery => {
            let _ = writeln!(
                s,
                "  Holds {:.1} GJ; charges or discharges at up to {}",
                crate::power::BATTERY_CAPACITY / 1e9,
                crate::power::format_watts(crate::power::BATTERY_RATE)
            );
            return;
        }
        MachineKind::Receiver => {
            let seen = crate::power::beam_visibility(pos, sun);
            let out = beam.output(seen);
            let fmt = crate::power::format_watts;
            if beam.available <= 0.0 {
                s.push_str("  No collectors in orbit yet: launch core metal to build the swarm\n");
            } else if seen <= 0.0 {
                s.push_str("  The swarm is below the horizon: the beam comes back at sunrise\n");
            } else {
                let _ = writeln!(
                    s,
                    "  Receiving {} of up to {}{}",
                    fmt(out),
                    fmt(crate::power::RECEIVER_MAX),
                    if sun.light < 1.0 && sun.eclipser().is_some() {
                        format!(" ({} is in the way)", sun.eclipser().unwrap_or("something"))
                    } else {
                        String::new()
                    }
                );
            }
            if beam.available > 0.0 {
                let _ = writeln!(
                    s,
                    "  The swarm beams {} in all; receivers that can see it want {}",
                    fmt(beam.available),
                    fmt(beam.wanted)
                );
            }
            return;
        }
        MachineKind::Solar => {
            let out = crate::power::solar_output(pos, sun.dir) * sun.light as f64;
            let up = crate::power::solar_output(pos, sun.dir) > 0.0;
            let eclipser = sun.eclipser().unwrap_or("something");
            let height = pos.normalize().dot(sun.dir).asin().to_degrees();
            let hour = sun.local_hour(pos.normalize());
            let clock = format!("{:02}:{:02}", hour as u32, (hour.fract() * 60.0) as u32);
            if up && sun.light < 1.0 {
                let _ = writeln!(
                    s,
                    "  Making {}: {eclipser} is hiding {:.0}% of the sun (eclipse)",
                    crate::power::format_watts(out),
                    (1.0 - sun.light) * 100.0
                );
            } else if up {
                let _ = writeln!(
                    s,
                    "  Making {}: the sun is {height:.0} degrees up (local time {clock})",
                    crate::power::format_watts(out)
                );
            } else {
                let _ = writeln!(
                    s,
                    "  Night (local time {clock}): batteries carry the grid until sunrise"
                );
            }
            return;
        }
        MachineKind::Driver | MachineKind::Loop => {
            let _ = writeln!(
                s,
                "  Throws up to {}/s of core metal from the team inventory into orbit",
                fmt_kg(crate::progress::launch_rate(kind))
            );
            return;
        }
        MachineKind::Storage => {
            let _ = writeln!(
                s,
                "  Holding {} / {}",
                fmt_kg(node.input.total()),
                fmt_kg(STORAGE_CAPACITY)
            );
            for (item, kg) in node.input.iter() {
                let _ = writeln!(s, "    {:<12} {}", item.name(), fmt_kg(kg));
            }
        }
    }
    for (_, edge) in factory.edges() {
        if edge.from == id {
            let _ = writeln!(s, "  out: {}/s", fmt_kg(edge.rate));
        }
        if edge.to == id {
            let _ = writeln!(s, "  in:  {}/s", fmt_kg(edge.rate));
        }
    }
}

fn hover(
    players: Query<&Player>,
    mut tool: ResMut<Tool>,
    machines: Query<(Entity, &Placed, &Machine, &OnBody)>,
    statuses: Query<&MachineStatus>,
    colonies: Query<&crate::swarm::ColonyView>,
    planet: Res<PlanetRes>,
    mut info: ResMut<HoverInfo>,
) {
    let Ok(p) = players.single() else { return };
    let reach = if p.flying { 600.0 } else { 20.0 };
    tool.hover_machine = pick_machine(&machines, planet.here, p.eye(), p.look_dir(), reach);
    info.0.clear();
    if tool.mode == ToolMode::Build(MachineKind::Drill)
        && let Some(target) = tool.target
    {
        drill_forecast(&planet, target, &mut info.0);
    }
    let Some(e) = tool.hover_machine else { return };
    let Ok((_, _, m, _)) = machines.get(e) else {
        return;
    };
    let _ = writeln!(info.0, "{}  (X to remove)", m.kind.name());
    if let Ok(view) = colonies.get(e) {
        crate::swarm::describe(view, &mut info.0);
    }
    if let Ok(status) = statuses.get(e) {
        info.0.push_str(&status.0);
    }
}

/// Turns clicks into requests to the host (which may be this game).
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn build_input(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    cursor: Query<&CursorOptions, With<PrimaryWindow>>,
    mut tool: ResMut<Tool>,
    machines: Query<(Entity, &Placed, &Machine)>,
    progress: Query<&Progress>,
    planet: Res<PlanetRes>,
) {
    if cursor
        .single()
        .is_ok_and(|c| c.grab_mode == CursorGrabMode::None)
    {
        return;
    }
    if keys.just_pressed(KeyCode::KeyR)
        && let Some(e) = tool.hover_machine
    {
        commands.client_trigger(RecipeRequest { machine: e });
        return;
    }
    if keys.just_pressed(KeyCode::KeyX)
        && let Some(e) = tool.hover_machine
    {
        commands.client_trigger(RemoveRequest { machine: e });
        if tool.link_from == Some(e) {
            tool.link_from = None;
        }
        return;
    }
    if !mouse.just_pressed(MouseButton::Left) || tool.cooldown > 0.0 {
        return;
    }
    match tool.mode {
        ToolMode::Build(kind) => {
            let Some(target) = tool.target else { return };
            if !progress.single().is_ok_and(|p| p.unlocked(kind)) {
                tool.last_action = format!("{} is locked: see GOAL", kind.name());
                return;
            }
            commands.client_trigger(BuildRequest {
                kind,
                point: target.into(),
                body: planet.here,
            });
        }
        ToolMode::Link => {
            let Some(e) = tool.hover_machine else {
                tool.link_from = None;
                tool.last_action = "Conveyor: point at a machine".into();
                return;
            };
            match tool.link_from {
                None => {
                    tool.link_from = Some(e);
                    tool.last_action = "Conveyor: now click where it goes".into();
                }
                Some(from) => {
                    tool.link_from = None;
                    if machines.contains(from) {
                        commands.client_trigger(LinkRequest { from, to: e });
                    }
                }
            }
        }
        _ => {}
    }
}

/// Host: builds a machine for a player.
fn on_build(
    req: On<FromClient<BuildRequest>>,
    mut commands: Commands,
    mut factory: ResMut<FactoryRes>,
    planet: Option<Res<PlanetRes>>,
    machines: Query<(&Placed, &OnBody), With<Machine>>,
    silos: crate::progress::Silos,
    progress: Query<&Progress>,
) {
    let Some(planet) = planet else { return };
    if req.body as usize >= planet.bodies.len() {
        return;
    }
    let target = Vec3::from(req.point);
    let clear = machines
        .iter()
        .all(|(p, b)| b.0 != req.body || p.pos().distance(target) > 5.5);
    let unlocked = progress.single().is_ok_and(|p| p.unlocked(req.kind));
    let cost = crate::progress::build_cost(req.kind);
    let short = cost.iter().find(|&&(item, kg)| {
        crate::progress::silo_amount(&factory, &silos, Some(req.body), item) < kg
    });
    let text = if !unlocked {
        format!("{} is locked: see GOAL", req.kind.name())
    } else if let Some(&(item, kg)) = short {
        format!(
            "Needs {} {} in silos on this moon (have {})",
            fmt_kg(kg),
            item.name(),
            fmt_kg(crate::progress::silo_amount(
                &factory,
                &silos,
                Some(req.body),
                item
            ))
        )
    } else if clear {
        for &(item, kg) in cost {
            crate::progress::take_from_silos(&mut factory, &silos, Some(req.body), item, kg);
        }
        spawn_machine(
            &mut commands,
            &mut factory,
            &planet,
            req.body,
            req.kind,
            target,
        );
        format!("Built {}", req.kind.name())
    } else {
        "Too close to another machine".into()
    };
    net::reply(&mut commands, req.client_id, text);
}

/// "2 kg Iron ingots + 1 kg Titanium -> 3 kg Actuators".
pub fn recipe_text(r: &flow::Recipe) -> String {
    let ins: Vec<String> = r
        .inputs
        .iter()
        .map(|&(i, kg)| format!("{kg} kg {}", i.name()))
        .collect();
    format!("{} -> {} kg {}", ins.join(" + "), r.out, r.output.name())
}

/// Host: steps a smelter or assembler on to its next recipe.
fn on_recipe(
    req: On<FromClient<RecipeRequest>>,
    mut commands: Commands,
    mut factory: ResMut<FactoryRes>,
    machines: Query<(&Machine, &Node, Has<crate::travel::AutoLaunch>)>,
) {
    let Ok((m, node, auto)) = machines.get(req.machine) else {
        return;
    };
    // R on a pad switches automatic launches.
    if m.kind == MachineKind::Pad {
        let text = if auto {
            commands
                .entity(req.machine)
                .remove::<crate::travel::AutoLaunch>();
            "Launch pad: manual"
        } else {
            commands
                .entity(req.machine)
                .insert(crate::travel::AutoLaunch::default());
            "Launch pad: ships its load when full and a launch window is open"
        };
        net::reply(&mut commands, req.client_id, text.to_string());
        return;
    }
    let Some(flow::NodeKind::Converter { recipes, selected }) =
        factory.node(node.0).map(|n| n.kind.clone())
    else {
        return;
    };
    // Smelters may also pick automatically; assemblers make one thing.
    let next = match selected {
        None => Some(0),
        Some(i) if i + 1 < recipes.len() => Some(i + 1),
        Some(_) if m.kind == MachineKind::Smelter => None,
        Some(_) => Some(0),
    };
    let text = match factory.select_recipe(node.0, next) {
        Some(r) => format!("{}: {}", m.kind.name(), r.name),
        None => format!("{}: any recipe", m.kind.name()),
    };
    net::reply(&mut commands, req.client_id, text);
}

/// Host: runs a conveyor for a player.
fn on_link(
    req: On<FromClient<LinkRequest>>,
    mut commands: Commands,
    mut factory: ResMut<FactoryRes>,
    machines: Query<(&Machine, &Node, &OnBody)>,
) {
    let (Ok((ma, na, ba)), Ok((mb, nb, bb))) = (machines.get(req.from), machines.get(req.to))
    else {
        return;
    };
    let text = match (ba == bb)
        .then(|| factory.connect(na.0, nb.0, CONVEYOR_CAPACITY))
        .flatten()
    {
        Some(edge) => {
            spawn_conveyor(&mut commands, edge, ba.0, req.from, req.to);
            format!("Conveyor {} -> {}", ma.kind.name(), mb.kind.name())
        }
        None => "Can't connect those".into(),
    };
    net::reply(&mut commands, req.client_id, text);
}

/// Host: removes a machine and its conveyors for a player.
fn on_remove(
    req: On<FromClient<RemoveRequest>>,
    mut commands: Commands,
    mut factory: ResMut<FactoryRes>,
    machines: crate::progress::Silos,
    conveyors: Query<(Entity, &Conveyor)>,
) {
    let e = req.machine;
    let Ok((m, node, body)) = machines.get(e) else {
        return;
    };
    let (kind, node, body) = (m.kind, node.0, body.0);
    // Don't throw away a store's contents or a pad's cargo.
    let held = factory
        .node(node)
        .map_or(0.0, |n| n.input.total() + n.output.total());
    if matches!(kind, MachineKind::Storage | MachineKind::Pad) && held > 1.0 {
        net::reply(
            &mut commands,
            req.client_id,
            format!(
                "{} still holds {}: belt it out before removing it",
                kind.name(),
                fmt_kg(held)
            ),
        );
        return;
    }
    // Give back what it cost, into silos on this moon.
    let mut back = 0.0;
    let mut lost = 0.0;
    for &(item, kg) in crate::progress::build_cost(kind) {
        let put = crate::progress::put_in_silos(&mut factory, &machines, body, node, item, kg);
        back += put;
        lost += kg - put;
    }
    factory.remove_node(node);
    for (ce, c) in &conveyors {
        if c.from == e || c.to == e {
            commands.entity(ce).despawn();
        }
    }
    commands.entity(e).despawn();
    let mut text = format!("Removed {}", kind.name());
    if back > 0.0 {
        text += &format!("; {} of parts back in the silos", fmt_kg(back));
    }
    if lost > 0.0 {
        text += &format!("; {} lost (no silo room on this moon)", fmt_kg(lost));
    }
    net::reply(&mut commands, req.client_id, text);
}

fn draw_previews(
    tool: Res<Tool>,
    players: Query<&Player>,
    machines: Query<(Entity, &Placed, &Machine)>,
    mut gizmos: Gizmos,
) {
    let color = Color::srgb(0.4, 0.9, 1.0);
    if let Some(e) = tool.hover_machine
        && let Ok((_, p, _)) = machines.get(e)
    {
        let pos = p.pos();
        let up = pos.normalize();
        let iso = Isometry3d::new(pos + up * 0.2, Quat::from_rotation_arc(Vec3::Z, up));
        gizmos.circle(iso, PICK_RADIUS, color);
    }
    match tool.mode {
        ToolMode::Build(_) => {
            if let Some(target) = tool.target {
                let frame = surface_frame(target);
                let tf = Transform::from_translation(frame.translation + frame.up() * 1.5)
                    .with_rotation(frame.rotation)
                    .with_scale(Vec3::new(4.5, 3.0, 4.5));
                gizmos.cube(tf, color);
            }
        }
        ToolMode::Link => {
            if let (Some(from), Ok(p)) = (tool.link_from, players.single())
                && let Ok((_, placed, _)) = machines.get(from)
            {
                let a = port(placed.pos());
                let b = tool.target.unwrap_or(p.eye() + p.look_dir() * 10.0);
                gizmos.line(a, b, color);
            }
        }
        _ => {}
    }
}

/// Little blocks of material riding the belts. Blocks sit on a fixed grid
/// that moves at belt speed; how full the belt is decides which grid slots
/// carry a block, so blocks never jump or appear to run backwards when the
/// rate changes.
fn draw_conveyor_flow(
    time: Res<Time>,
    mut phase: Local<f64>,
    conveyors: Query<(&Conveyor, &ConveyorFlow, &OnBody)>,
    machines: Query<&Placed>,
    planet: Res<PlanetRes>,
    mut gizmos: Gizmos<FlowGizmos>,
) {
    const SPEED: f64 = 3.0;
    const SPACING: f64 = 1.2;
    *phase += time.delta_secs_f64() * SPEED;
    let offset = phase.rem_euclid(SPACING);
    let first_slot = (*phase / SPACING).floor() as i64;
    for (c, flow, body) in &conveyors {
        if body.0 != planet.here {
            continue;
        }
        let fill = (flow.rate as f64 / CONVEYOR_CAPACITY).clamp(0.0, 1.0);
        if fill < 0.002 {
            continue;
        }
        let (Ok(pa), Ok(pb)) = (machines.get(c.from), machines.get(c.to)) else {
            continue;
        };
        let (a, b) = (port(pa.pos()), port(pb.pos()));
        let len = a.distance(b) as f64;
        let dir = (b - a).normalize();
        let up = ((a + b) * 0.5).normalize();
        let color = flow
            .item
            .and_then(|i| Item::ALL.get(i as usize))
            .map_or(Color::WHITE, |&i| palette::item_color(i));
        // Even a trickle shows some blocks.
        let shown = 0.15 + 0.85 * fill;
        let mut i = 0i64;
        loop {
            let s = offset + i as f64 * SPACING;
            if s >= len {
                break;
            }
            let slot = first_slot - i;
            if (slot as f64 * 0.618_034).rem_euclid(1.0) < shown {
                let p = a + dir * s as f32 + up * 0.25;
                let tf = Transform::from_translation(p)
                    .looking_to(dir, up)
                    .with_scale(Vec3::splat(0.4));
                gizmos.cube(tf, color);
            }
            i += 1;
        }
    }
}

/// A solar array's panel, which turns to follow the sun.
#[derive(Component)]
struct SolarPanel;

/// Everyone: turns solar panels to face the sun, and lays them flat at
/// night.
fn track_sun(
    time: Res<Time>,
    sun: Res<crate::sky::Sun>,
    machines: Query<&Placed>,
    mut panels: Query<(&ChildOf, &mut Transform), With<SolarPanel>>,
) {
    let k = (time.delta_secs() * 2.0).min(1.0);
    for (parent, mut tf) in &mut panels {
        let Ok(placed) = machines.get(parent.parent()) else {
            continue;
        };
        let frame = surface_frame(placed.pos());
        let local = frame.rotation.inverse() * sun.dir;
        let target = if local.y > -0.05 {
            Quat::from_rotation_arc(Vec3::Y, (local + Vec3::Y * 0.05).normalize())
        } else {
            Quat::IDENTITY
        };
        tf.rotation = tf.rotation.slerp(target, k);
    }
}

/// Rail length, thickness and elevation of a launcher.
fn launcher_shape(kind: MachineKind) -> (f32, f32, f32) {
    match kind {
        MachineKind::Loop => (90.0, 2.0, 0.45),
        _ => (30.0, 0.8, 0.6),
    }
}

/// Which way a launcher's rail points, in its own frame.
fn launch_dir_local(kind: MachineKind) -> Vec3 {
    let (_, _, angle) = launcher_shape(kind);
    Vec3::new(0.0, angle.sin(), angle.cos())
}

/// Glowing slugs of core metal racing up each launcher while the team is
/// launching.
fn draw_launches(
    time: Res<Time>,
    progress: Query<&Progress>,
    machines: Query<(&Machine, &Placed, &OnBody)>,
    planet: Res<PlanetRes>,
    mut gizmos: Gizmos<FlowGizmos>,
) {
    let Ok(p) = progress.single() else { return };
    if p.launch_rate <= 0.0 {
        return;
    }
    let t = time.elapsed_secs();
    let color = Color::srgb(1.0, 0.55, 0.15);
    for (m, placed, body) in &machines {
        if body.0 != planet.here || !matches!(m.kind, MachineKind::Driver | MachineKind::Loop) {
            continue;
        }
        let (len, thick, _) = launcher_shape(m.kind);
        let frame = surface_frame(placed.pos());
        let start = frame.translation + frame.up() * thick * 1.6;
        let dir = frame.rotation * launch_dir_local(m.kind);
        // Slugs accelerate along the rail and fly on out of sight.
        let reach = len * 12.0;
        for i in 0..12 {
            let f = (t * 0.6 + i as f32 / 12.0).fract();
            let d = reach * f * f;
            let a = start + dir * d;
            gizmos.line(a, a + dir * (1.0 + d * 0.05), color);
        }
    }
}
