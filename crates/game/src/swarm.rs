//! Robot swarms: a swarm hub seeds a colony of mining robots that dig their
//! own open pit, refine trace iron into more robots, and pass the ore they
//! find to the factory. The colony model is the `swarm` crate; this module
//! runs it on the host, turns its digging into pit steps on the terrain,
//! and draws a crowd of robots on every player's screen.

use crate::factory::{FactoryRes, FactoryStats, Machine, MachineKind, Node, Placed, ore_item};
use crate::net::{GameState, is_authority};
use crate::player::Inventory;
use crate::terrain::{OnBody, PlanetRes, TerrainEdited, TerrainLog, TerrainOp, edit_terrain};
use bevy::math::DVec3;
use bevy::prelude::*;
use planet::Resource;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use swarm::{Colony, Params, Upgrade, Upgrades};

/// Robots that come with a new hub.
const SEED_ROBOTS: u64 = 8;
/// How often a colony lowers its pit, seconds.
const STEP_INTERVAL: f32 = 1.0;
/// Rough density of what the swarm digs, kg/m^3, for sizing pit steps.
const ROCK_DENSITY: f64 = 2800.0;
/// Most robots drawn for one hub, and for all hubs together.
const SHOWN_PER_HUB: usize = 400;
const SHOWN_TOTAL: usize = 1500;
const ROBOT_SPEED: f32 = 4.0;

pub struct SwarmPlugin;

impl Plugin for SwarmPlugin {
    fn build(&self, app: &mut App) {
        let playing = in_state(GameState::Playing);
        app.init_resource::<NextExcavation>()
            .add_systems(Startup, setup_robot_assets)
            .add_systems(
                FixedUpdate,
                (init_hubs, run_colonies)
                    .chain()
                    .run_if(is_authority)
                    .run_if(playing.clone()),
            )
            .add_systems(Update, animate_robots.run_if(playing));
    }
}

/// What everyone sees of a colony. Replicated, on the hub.
#[derive(Component, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ColonyView {
    pub robots: u64,
    pub working: u64,
    /// Pit floor radius, m.
    pub radius: f32,
    /// Pit floor depth below where the hub was built, m.
    pub depth: f32,
    /// kg/s.
    pub dig_rate: f64,
    /// Everything dug so far, kg.
    pub dug: f64,
    pub doubling: f32,
    /// Pumping the molten core.
    pub at_core: bool,
    /// Nothing left to dig or pump.
    pub done: bool,
    /// Unit vector to the pit centre.
    pub centre: [f32; 3],
    /// The planet excavation this colony digs.
    pub excavation: u32,
    /// Upgrade levels and what's paid toward the next, by [`Upgrade`].
    pub upgrades: [u8; 2],
    pub paid: [f32; 2],
}

/// Host only: the colony itself.
#[derive(Component)]
pub(crate) struct ColonyState {
    pub(crate) colony: Colony,
    pub(crate) upgrades: Upgrades,
    pub(crate) excavation: u32,
    pub(crate) centre: DVec3,
    /// Ground radius where the hub was built.
    pub(crate) top: f32,
    pub(crate) floor: f32,
    pub(crate) timer: f32,
}

#[derive(Resource, Default)]
pub(crate) struct NextExcavation(pub(crate) u32);

/// Host: gives each new hub its colony.
fn init_hubs(
    mut commands: Commands,
    mut next: ResMut<NextExcavation>,
    hubs: Query<(Entity, &Machine, &Placed), Without<ColonyState>>,
) {
    for (e, m, p) in &hubs {
        if m.kind != MachineKind::Hub {
            continue;
        }
        let pos = p.pos();
        let id = next.0;
        next.0 += 1;
        let state = ColonyState {
            colony: Colony::new(Params::default(), SEED_ROBOTS),
            upgrades: Upgrades::default(),
            excavation: id,
            centre: pos.normalize().as_dvec3(),
            top: pos.length(),
            floor: pos.length(),
            timer: 0.0,
        };
        let view = view_of(&state);
        commands.entity(e).insert((state, view));
    }
}

pub(crate) fn view_of(s: &ColonyState) -> ColonyView {
    let c = &s.colony;
    ColonyView {
        robots: c.robots,
        working: c.working(),
        radius: c.radius,
        depth: s.top - s.floor,
        dig_rate: c.dig_rate(),
        dug: c.dug,
        doubling: c.doubling_time() as f32,
        at_core: c.at_core,
        done: c.done,
        centre: s.centre.as_vec3().into(),
        excavation: s.excavation,
        upgrades: s.upgrades.level,
        paid: s.upgrades.paid.map(|p| p as f32),
    }
}

/// The material that buys an upgrade.
pub fn upgrade_item(u: Upgrade) -> flow::Item {
    match u {
        Upgrade::Cutters => flow::Item::Titanium,
        Upgrade::Fabricators => flow::Item::IronIngot,
    }
}

/// Host: grows each colony and lowers its pit.
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn run_colonies(
    time: Res<Time>,
    mut planet: ResMut<PlanetRes>,
    mut log: ResMut<TerrainLog>,
    mut factory: ResMut<FactoryRes>,
    mut stats: ResMut<FactoryStats>,
    mut inventory: ResMut<Inventory>,
    mut edited: MessageWriter<TerrainEdited>,
    mut colonies: Query<(&mut ColonyState, &mut ColonyView, &Node, &OnBody)>,
    mut machines: Query<(&mut Placed, &OnBody)>,
    grid: Res<crate::power::Grid>,
) {
    let dt = time.delta_secs();
    for (mut s, mut view, node, body) in &mut colonies {
        let s = &mut *s;
        // Spend what's been belted into the hub on upgrades.
        if let Some(n) = factory.node_mut(node.0) {
            let before = s.upgrades.level;
            for u in Upgrade::ALL {
                let item = upgrade_item(u);
                let used = s.upgrades.pay(u, n.input.get(item));
                n.input.take(item, used);
            }
            if s.upgrades.level != before {
                s.colony.params = s.upgrades.apply(Params::default());
                for u in Upgrade::ALL {
                    if s.upgrades.level[u.index()] != before[u.index()] {
                        info!(
                            "Hub upgraded: {} level {}",
                            u.name(),
                            s.upgrades.level[u.index()]
                        );
                    }
                }
            }
        }
        s.colony.step(dt as f64 * grid.speed(body.0));
        s.timer -= dt;
        if s.timer > 0.0 {
            continue;
        }
        s.timer = STEP_INTERVAL;
        let c = &mut s.colony;
        c.depth = s.top - s.floor;
        // A moon being taken apart is stripped evenly, not dug in pits.
        if planet.body(body.0).scale() < 1.0 {
            c.done = true;
        }
        if c.done {
            continue;
        }
        let r = if c.at_core {
            // Pump the melt; the pit floor follows it down.
            if c.owed < 1.0 {
                continue;
            }
            let op = TerrainOp::TapCore {
                id: s.excavation,
                kg: c.owed,
            };
            edit_terrain(&mut planet, body.0, &mut log, &mut edited, op)
        } else {
            // Widen the pit to fit the robots, in steps worth a terrain edit.
            let wanted = c.wanted_radius();
            let widen =
                wanted >= c.radius * 1.1 || (wanted > c.radius && wanted >= c.params.max_radius);
            if widen {
                c.radius = wanted;
            }
            // Lower the floor by what the robots have dug since the last step.
            let area =
                std::f64::consts::PI * (c.radius as f64 + 0.5 * c.depth as f64 + 5.0).powi(2);
            let drop = (c.owed.max(0.0) / (area * ROCK_DENSITY)).min(20.0) as f32;
            if !widen && drop < 0.05 {
                continue;
            }
            let op = TerrainOp::Excavate {
                id: s.excavation,
                centre: s.centre.as_vec3().into(),
                radius: c.radius,
                floor: s.floor - drop,
            };
            edit_terrain(&mut planet, body.0, &mut log, &mut edited, op)
        };
        let ore = c.credit(&r.mined);
        for res in Resource::ALL {
            let kg = r.mined.get(res);
            if res == Resource::CoreMetal {
                // Molten metal goes straight to the team.
                inventory.0.add(res, kg);
                continue;
            }
            match ore_item(res) {
                Some(item) => {
                    // A full hopper spills onto the tailings.
                    let kept = factory.inject(node.0, item, ore.get(res));
                    stats.tailings += kg - kept;
                }
                None => stats.tailings += kg,
            }
        }
        let world = planet.body(body.0);
        if let Some((_, e)) = world.excavations().find(|(id, _)| *id == s.excavation) {
            s.floor = e.floor;
            c.at_core = e.floor <= world.core_radius_now() + 0.01;
            c.done = c.at_core && world.core_mass() <= 0.0;
        }
        // Machines in the pit ride the floor down.
        for (mut p, on) in &mut machines {
            if on != body {
                continue;
            }
            let pos = p.pos();
            let cap = world.excavation_cap(pos.normalize().as_dvec3());
            if cap < pos.length() - 0.05 {
                p.pos = (pos.normalize() * cap).into();
            }
        }
        let new = view_of(s);
        if *view != new {
            *view = new;
        }
    }
}

/// HUD lines for a colony.
pub fn describe(v: &ColonyView, s: &mut String) {
    let _ = write!(s, "  {} robots", count(v.robots));
    if v.done {
        s.push_str(", resting: the core is drained\n");
    } else if v.at_core {
        let _ = writeln!(
            s,
            ", pumping the molten core: {}/s of metal",
            crate::player::format_mass(v.dig_rate)
        );
    } else if v.working < v.robots {
        let _ = writeln!(s, ", {} digging: the pit is full", count(v.working));
    } else {
        let _ = writeln!(s, ", doubling every {:.0} s", v.doubling);
    }
    let _ = writeln!(
        s,
        "  Pit floor {:.0} m across, {:.0} m down   digging {}/s",
        v.radius * 2.0,
        v.depth,
        crate::player::format_mass(v.dig_rate)
    );
    let _ = writeln!(s, "  Dug so far {}", crate::player::format_mass(v.dug));
    let fmt = crate::player::format_mass;
    for u in Upgrade::ALL {
        let level = v.upgrades[u.index()];
        let _ = write!(s, "  {} {level}/{}", u.name(), Upgrade::MAX_LEVEL);
        match u.cost(level) {
            Some(cost) => {
                let _ = writeln!(
                    s,
                    ": belt in {} for the next ({} / {})",
                    upgrade_item(u).name(),
                    fmt(v.paid[u.index()] as f64),
                    fmt(cost)
                );
            }
            None => s.push_str(": maxed\n"),
        }
    }
}

/// A count with thousands separators.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// One robot drawn for show. Robots aren't simulated one by one; these
/// wander their hub's pit, stopping to dig.
#[derive(Component)]
struct Robot {
    hub: Entity,
    /// Position and target in the pit's tangent plane, m from the centre.
    at: Vec2,
    target: Vec2,
    wait: f32,
}

#[derive(Resource)]
struct RobotAssets {
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
}

fn setup_robot_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(RobotAssets {
        mesh: meshes.add(Cuboid::new(1.0, 0.5, 1.4)),
        material: materials.add(StandardMaterial {
            base_color: Color::srgb(0.85, 0.82, 0.95),
            emissive: LinearRgba::rgb(0.15, 0.08, 0.35),
            perceptual_roughness: 0.5,
            ..default()
        }),
    });
}

/// Tangent axes at a pit centre.
fn frame(centre: Vec3) -> (Vec3, Vec3) {
    let t = centre.any_orthonormal_vector();
    (t, centre.cross(t))
}

/// Everyone: keeps a crowd of robots in each pit and moves them about.
fn animate_robots(
    mut commands: Commands,
    time: Res<Time>,
    planet: Res<PlanetRes>,
    assets: Res<RobotAssets>,
    hubs: Query<(Entity, &ColonyView, &Placed, &OnBody)>,
    mut robots: Query<(Entity, &mut Robot, &mut Transform)>,
    mut rng: Local<u64>,
) {
    if *rng == 0 {
        *rng = 0x9e37_79b9_7f4a_7c15;
    }
    let mut rand = || {
        // xorshift: plenty for wandering robots.
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        (*rng >> 11) as f32 / (1u64 << 53) as f32
    };
    let pr = planet.spec.radius;
    let dt = time.delta_secs();

    // How many to show per hub.
    let mut shown: Vec<(Entity, usize, usize)> = Vec::new();
    let mut budget = SHOWN_TOTAL;
    for (e, v, _, body) in &hubs {
        if body.0 != planet.here {
            continue; // robots on other bodies aren't drawn
        }
        let want = (v.robots as usize).min(SHOWN_PER_HUB).min(budget);
        budget -= want;
        shown.push((e, want, 0));
    }
    for (e, mut r, mut tf) in &mut robots {
        let Some(slot) = shown.iter_mut().find(|s| s.0 == r.hub) else {
            commands.entity(e).despawn();
            continue;
        };
        if slot.2 >= slot.1 {
            commands.entity(e).despawn();
            continue;
        }
        slot.2 += 1;
        let Ok((_, v, hub, _)) = hubs.get(r.hub) else {
            continue;
        };
        let centre = Vec3::from(v.centre);
        let roam = (v.radius - 1.0).max(3.0);
        // Dig a while, then crawl somewhere else on the floor.
        if r.wait > 0.0 {
            r.wait -= dt;
        } else {
            let to = r.target - r.at;
            let step = ROBOT_SPEED * dt;
            if to.length() <= step {
                r.at = r.target;
                r.wait = 0.5 + 2.5 * rand();
                let a = rand() * std::f32::consts::TAU;
                r.target = Vec2::from_angle(a) * roam * rand().sqrt();
            } else {
                r.at += to.normalize() * step;
            }
        }
        if r.target.length() > roam {
            let len = r.target.length();
            r.target *= roam / len;
        }
        let (t, b) = frame(centre);
        let dir = (centre + (t * r.at.x + b * r.at.y) / pr).normalize();
        let ground = planet
            .excavation_cap(dir.as_dvec3())
            .min(hub.pos().length());
        let heading = r.target - r.at;
        let fwd = (t * heading.x + b * heading.y).normalize_or(t);
        let bob = if r.wait > 0.0 {
            0.08 * (time.elapsed_secs() * 9.0 + r.at.x).sin()
        } else {
            0.0
        };
        *tf = Transform::from_translation(dir * (ground + 0.25 + bob)).looking_to(fwd, dir);
    }
    // Spawn robots that are missing, at the hub.
    for (hub, want, have) in shown {
        let Ok((_, v, _, _)) = hubs.get(hub) else {
            continue;
        };
        let roam = (v.radius - 1.0).max(3.0);
        for _ in have..want {
            let a = rand() * std::f32::consts::TAU;
            commands.spawn((
                Robot {
                    hub,
                    at: Vec2::from_angle(a) * 2.0,
                    target: Vec2::from_angle(a) * roam * rand().sqrt(),
                    wait: rand(),
                },
                Mesh3d(assets.mesh.clone()),
                MeshMaterial3d(assets.material.clone()),
                Transform::default(),
            ));
        }
    }
}
