//! Machines on the terrain: drills that really dig, smelters, storage silos
//! and conveyors between them. The material flow itself is the `flow` crate;
//! this module places machines, drives the drills, and draws everything.

use crate::palette;
use crate::player::{Player, Tool, ToolMode};
use crate::terrain::{PlanetRes, TerrainEdited};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use flow::{EdgeId, Factory, Item, NodeId};
use planet::Resource;
use std::fmt::Write;

/// Simulation rate for the factory and drills.
const FACTORY_HZ: f64 = 20.0;
/// Conveyor capacity, kg/s.
pub const CONVEYOR_CAPACITY: f64 = 600.0;
/// A drill digs one step this often, seconds.
const DRILL_INTERVAL: f32 = 1.0;
const DRILL_RADIUS: f32 = 2.0;
const DRILL_STEP: f32 = 0.2;
/// How deep a drill can follow ore below where it was built.
const DRILL_MAX_DEPTH: f32 = 40.0;
const DRILL_HOPPER: f64 = 20_000.0;
const STORAGE_CAPACITY: f64 = 5.0e6;
/// Machines are picked within this distance of their centre.
const PICK_RADIUS: f32 = 3.0;
/// Height of conveyor attachment points above a machine's base.
const PORT_HEIGHT: f32 = 1.6;

pub struct FactoryPlugin;

impl Plugin for FactoryPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(FactoryRes(Factory::new()))
            .insert_resource(Time::<Fixed>::from_hz(FACTORY_HZ))
            .init_resource::<FactoryStats>()
            .init_resource::<HoverInfo>()
            .init_gizmo_group::<FlowGizmos>()
            .add_systems(Startup, setup_assets)
            .add_systems(FixedUpdate, (run_drills, tick_factory).chain())
            .add_systems(
                Update,
                (hover, build_input, draw_previews, draw_conveyor_flow).chain(),
            );
    }
}

/// Gizmos for material on belts: unlike tool markers, these are hidden by
/// terrain and machines.
#[derive(Default, Reflect, GizmoConfigGroup)]
struct FlowGizmos;

#[derive(Resource, Deref, DerefMut)]
pub struct FactoryRes(pub Factory);

/// Running totals for the HUD.
#[derive(Resource, Default)]
pub struct FactoryStats {
    /// Waste rock the drills have dug, kg.
    pub tailings: f64,
}

/// What the cursor is on, for the HUD.
#[derive(Resource, Default)]
pub struct HoverInfo(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineKind {
    Drill,
    Smelter,
    Storage,
}

impl MachineKind {
    pub fn name(self) -> &'static str {
        match self {
            MachineKind::Drill => "Drill",
            MachineKind::Smelter => "Smelter",
            MachineKind::Storage => "Storage silo",
        }
    }
}

#[derive(Component)]
pub struct Machine {
    pub kind: MachineKind,
    pub node: NodeId,
}

#[derive(Component)]
pub struct Drill {
    /// Surface direction the drill digs down along.
    dir: Vec3,
    /// Ground radius where it was built.
    built_at: f32,
    timer: f32,
    /// Ore fraction of the last step, by item.
    last_grade: Option<(Item, f64)>,
    status: &'static str,
}

#[derive(Component)]
pub struct Conveyor {
    pub edge: EdgeId,
    pub from: Entity,
    pub to: Entity,
}

#[derive(Resource)]
pub struct MachineAssets {
    mats: [Handle<StandardMaterial>; 5],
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
        ],
        cube: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
        cylinder: meshes.add(Cylinder::new(0.5, 1.0)),
    });
}

/// Item a dug resource becomes, if it's ore.
fn ore_item(r: Resource) -> Option<Item> {
    match r {
        Resource::IronOre => Some(Item::IronOre),
        Resource::Ilmenite => Some(Item::Ilmenite),
        Resource::WaterIce => Some(Item::WaterIce),
        _ => None,
    }
}

fn run_drills(
    time: Res<Time>,
    mut planet: ResMut<PlanetRes>,
    mut factory: ResMut<FactoryRes>,
    mut stats: ResMut<FactoryStats>,
    mut drills: Query<(&Machine, &mut Drill)>,
    mut edited: MessageWriter<TerrainEdited>,
) {
    let dt = time.delta_secs();
    for (m, mut d) in &mut drills {
        d.timer -= dt;
        if d.timer > 0.0 {
            continue;
        }
        d.timer = DRILL_INTERVAL;
        if factory.source_space(m.node) < DRILL_HOPPER * 0.25 {
            d.status = "Hopper full";
            continue;
        }
        let ground = planet.height_at_dir(d.dir.as_dvec3());
        if d.built_at - ground >= DRILL_MAX_DEPTH {
            d.status = "At maximum depth";
            continue;
        }
        let r = planet.dig_shaft(d.dir * ground, DRILL_RADIUS, DRILL_STEP);
        if r.samples_changed == 0 {
            d.status = "Can't dig deeper";
            continue;
        }
        edited.write(TerrainEdited {
            dir: r.affected_dir,
            angle: r.affected_angle,
        });
        let total = r.mined.total().max(1e-9);
        let mut best: Option<(Item, f64)> = None;
        for res in Resource::ALL {
            let kg = r.mined.get(res);
            match ore_item(res) {
                Some(item) => {
                    factory.inject(m.node, item, kg);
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

fn tick_factory(time: Res<Time>, mut factory: ResMut<FactoryRes>) {
    factory.tick(time.delta_secs_f64());
}

fn surface_frame(planet: &PlanetRes, point: Vec3) -> Transform {
    let up = point.normalize();
    let ground = planet.height_at_dir(up.as_dvec3());
    Transform::from_translation(up * ground).with_rotation(Quat::from_rotation_arc(Vec3::Y, up))
}

pub fn spawn_machine(
    commands: &mut Commands,
    assets: &MachineAssets,
    factory: &mut Factory,
    planet: &PlanetRes,
    kind: MachineKind,
    point: Vec3,
) -> (Entity, NodeId) {
    let frame = surface_frame(planet, point);
    let part = |mesh: &Handle<Mesh>, mat: usize, pos: Vec3, scale: Vec3| {
        (
            Mesh3d(mesh.clone()),
            MeshMaterial3d(assets.mats[mat].clone()),
            Transform::from_translation(pos).with_scale(scale),
        )
    };
    let node = match kind {
        MachineKind::Drill => factory.source(DRILL_HOPPER),
        MachineKind::Smelter => factory.smelter(),
        MachineKind::Storage => factory.storage(STORAGE_CAPACITY),
    };
    let mut e = commands.spawn((frame, Visibility::default(), Machine { kind, node }));
    match kind {
        MachineKind::Drill => {
            let up = frame.translation.normalize();
            e.insert(Drill {
                dir: up,
                built_at: frame.translation.length(),
                timer: 0.0,
                last_grade: None,
                status: "Starting",
            });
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
    (e.id(), node)
}

pub fn port(t: &Transform) -> Vec3 {
    t.translation + t.translation.normalize() * PORT_HEIGHT
}

pub fn spawn_conveyor(
    commands: &mut Commands,
    assets: &MachineAssets,
    edge: EdgeId,
    (from, a): (Entity, Vec3),
    (to, b): (Entity, Vec3),
) {
    let mid = (a + b) * 0.5;
    let len = a.distance(b);
    let tf = Transform::from_translation(mid)
        .looking_to((b - a).normalize(), mid.normalize())
        .with_scale(Vec3::new(0.9, 0.25, len));
    commands.spawn((
        Mesh3d(assets.cube.clone()),
        MeshMaterial3d(assets.mats[4].clone()),
        tf,
        Conveyor { edge, from, to },
    ));
}

/// Finds the machine the player is pointing at.
fn pick_machine(
    machines: &Query<(Entity, &Transform, &Machine)>,
    eye: Vec3,
    dir: Vec3,
    reach: f32,
) -> Option<Entity> {
    let mut best: Option<(Entity, f32)> = None;
    for (e, t, _) in machines.iter() {
        let c = t.translation + t.translation.normalize() * 2.0;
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

fn fmt_kg(kg: f64) -> String {
    crate::player::format_mass(kg)
}

fn hover(
    players: Query<&Player>,
    mut tool: ResMut<Tool>,
    machines: Query<(Entity, &Transform, &Machine)>,
    drills: Query<&Drill>,
    planet: Res<PlanetRes>,
    factory: Res<FactoryRes>,
    mut info: ResMut<HoverInfo>,
) {
    let Ok(p) = players.single() else { return };
    let reach = if p.flying { 600.0 } else { 20.0 };
    tool.hover_machine = pick_machine(&machines, p.eye(), p.look_dir(), reach);
    info.0.clear();
    let Some(e) = tool.hover_machine else { return };
    let Ok((_, _, m)) = machines.get(e) else {
        return;
    };
    let Some(node) = factory.node(m.node) else {
        return;
    };
    let s = &mut info.0;
    let _ = writeln!(s, "{}  (X to remove)", m.kind.name());
    match m.kind {
        MachineKind::Drill => {
            if let Ok(d) = drills.get(e) {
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
        MachineKind::Smelter => {
            match node.active_recipe {
                Some(r) => {
                    let _ = writeln!(
                        s,
                        "  {} -> {}  {}/s",
                        r.input.name(),
                        r.output.name(),
                        fmt_kg(node.produced_rate)
                    );
                }
                None => s.push_str("  Idle: feed it iron ore, ilmenite or ice\n"),
            }
            let _ = writeln!(
                s,
                "  In {}   Out {}",
                fmt_kg(node.input.total()),
                fmt_kg(node.output.total())
            );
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
        if edge.from == m.node {
            let _ = writeln!(s, "  out: {}/s", fmt_kg(edge.rate));
        }
        if edge.to == m.node {
            let _ = writeln!(s, "  in:  {}/s", fmt_kg(edge.rate));
        }
    }
}

#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn build_input(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    cursor: Query<&CursorOptions, With<PrimaryWindow>>,
    assets: Res<MachineAssets>,
    mut factory: ResMut<FactoryRes>,
    planet: Res<PlanetRes>,
    mut tool: ResMut<Tool>,
    machines: Query<(Entity, &Transform, &Machine)>,
    conveyors: Query<(Entity, &Conveyor)>,
) {
    if cursor
        .single()
        .is_ok_and(|c| c.grab_mode == CursorGrabMode::None)
    {
        return;
    }
    // Remove the machine under the cursor, and its conveyors.
    if keys.just_pressed(KeyCode::KeyX)
        && let Some(e) = tool.hover_machine
        && let Ok((_, _, m)) = machines.get(e)
    {
        factory.remove_node(m.node);
        for (ce, c) in &conveyors {
            if c.from == e || c.to == e {
                commands.entity(ce).despawn();
            }
        }
        commands.entity(e).despawn();
        tool.last_action = format!("Removed {}", m.kind.name());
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
            let clear = machines
                .iter()
                .all(|(_, t, _)| t.translation.distance(target) > 5.5);
            if !clear {
                tool.last_action = "Too close to another machine".into();
                return;
            }
            spawn_machine(&mut commands, &assets, &mut factory, &planet, kind, target);
            tool.last_action = format!("Built {}", kind.name());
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
                    let (Ok((_, ta, ma)), Ok((_, tb, mb))) = (machines.get(from), machines.get(e))
                    else {
                        return;
                    };
                    match factory.connect(ma.node, mb.node, CONVEYOR_CAPACITY) {
                        Some(edge) => {
                            spawn_conveyor(
                                &mut commands,
                                &assets,
                                edge,
                                (from, port(ta)),
                                (e, port(tb)),
                            );
                            tool.last_action =
                                format!("Conveyor {} -> {}", ma.kind.name(), mb.kind.name());
                        }
                        None => tool.last_action = "Can't connect those".into(),
                    }
                }
            }
        }
        _ => {}
    }
}

fn draw_previews(
    tool: Res<Tool>,
    planet: Res<PlanetRes>,
    players: Query<&Player>,
    machines: Query<(Entity, &Transform, &Machine)>,
    mut gizmos: Gizmos,
) {
    let color = Color::srgb(0.4, 0.9, 1.0);
    if let Some(e) = tool.hover_machine
        && let Ok((_, t, _)) = machines.get(e)
    {
        let up = t.translation.normalize();
        let iso = Isometry3d::new(
            t.translation + up * 0.2,
            Quat::from_rotation_arc(Vec3::Z, up),
        );
        gizmos.circle(iso, PICK_RADIUS, color);
    }
    match tool.mode {
        ToolMode::Build(_) => {
            if let Some(target) = tool.target {
                let frame = surface_frame(&planet, target);
                let tf = Transform::from_translation(frame.translation + frame.up() * 1.5)
                    .with_rotation(frame.rotation)
                    .with_scale(Vec3::new(4.5, 3.0, 4.5));
                gizmos.cube(tf, color);
            }
        }
        ToolMode::Link => {
            if let (Some(from), Ok(p)) = (tool.link_from, players.single())
                && let Ok((_, t, _)) = machines.get(from)
            {
                let a = port(t);
                let b = tool.target.unwrap_or(p.eye() + p.look_dir() * 10.0);
                gizmos.line(a, b, color);
            }
        }
        _ => {}
    }
}

/// Little blocks of material riding the belts, spaced by flow rate.
fn draw_conveyor_flow(
    time: Res<Time>,
    factory: Res<FactoryRes>,
    conveyors: Query<&Conveyor>,
    transforms: Query<&Transform, With<Machine>>,
    mut gizmos: Gizmos<FlowGizmos>,
) {
    let t = time.elapsed_secs();
    for c in &conveyors {
        let Some(edge) = factory.edge(c.edge) else {
            continue;
        };
        if edge.rate < 1.0 {
            continue;
        }
        let (Ok(ta), Ok(tb)) = (transforms.get(c.from), transforms.get(c.to)) else {
            continue;
        };
        let (a, b) = (port(ta), port(tb));
        let len = a.distance(b);
        let dir = (b - a) / len;
        let up = ((a + b) * 0.5).normalize();
        // Fuller belts carry blocks closer together.
        let spacing = (6.0 - 5.0 * (edge.rate / CONVEYOR_CAPACITY) as f32).max(1.0);
        let speed = 3.0;
        let color = edge.last_item.map_or(Color::WHITE, palette::item_color);
        let mut s = (t * speed) % spacing;
        while s < len {
            let p = a + dir * s + up * 0.25;
            let tf = Transform::from_translation(p)
                .looking_to(dir, up)
                .with_scale(Vec3::splat(0.4));
            gizmos.cube(tf, color);
            s += spacing;
        }
    }
}
