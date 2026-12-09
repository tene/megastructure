//! Saving and loading the world (host only).
//!
//! A save holds the seed and every terrain edit, which rebuild the moon
//! exactly (the same log late joiners get), plus everything else the host
//! simulates: machines and what they hold, conveyors, swarm colonies, the
//! team's inventory and progress, the batteries, the clock and where you
//! stood. Saves are JSON in `saves/`, written whole to a temporary file and
//! renamed, so a crash mid-save can't corrupt the last one.
//!
//! `megastructure [host | solo] [--world NAME] [--new]`: the host loads
//! `saves/NAME.json` (default `world`) if it exists. `--new` starts fresh,
//! keeping the old save as a backup. F5 saves; the game also saves every
//! few minutes and when you quit.

use crate::factory::{
    Conveyor, Drill, FactoryRes, FactoryStats, Machine, MachineKind, Node, Placed, spawn_conveyor,
    spawn_machine,
};
use crate::net::{GameState, TeamStats, is_authority};
use crate::player::{Inventory, Player, Tool};
use crate::progress::Progress;
use crate::swarm::{ColonyState, NextExcavation, view_of};
use crate::terrain::{BodyId, OnBody, PlanetRes, STARTER, TerrainEdited, TerrainLog, TerrainOp};
use crate::travel::AutoLaunch;
use bevy::app::AppExit;
use bevy::math::DVec3;
use bevy::prelude::*;
use bevy::window::WindowCloseRequested;
use flow::Item;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use swarm::{Colony, Params, Upgrades};

/// Bumped when old saves can no longer be read.
const VERSION: u32 = 1;
/// Seconds between autosaves (real time).
const AUTOSAVE_INTERVAL: f32 = 180.0;

/// Where this game saves, from the command line.
#[derive(Resource, Clone, Debug)]
pub struct SaveSlot {
    pub path: PathBuf,
}

impl SaveSlot {
    /// Reads `--world NAME` and `--new` from the command line, and the save
    /// to continue from, if any. Returns the slot, the save, and the other
    /// arguments.
    pub fn from_args() -> Result<(Self, Option<SaveFile>, Vec<String>), String> {
        let mut name = "world".to_string();
        let mut fresh = false;
        let mut rest = Vec::new();
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            match a.as_str() {
                "--world" => name = args.next().ok_or("--world needs a name")?,
                "--new" => fresh = true,
                _ => rest.push(a),
            }
        }
        if name.is_empty() || name.contains(['/', '\\', '.']) {
            return Err(format!("not a world name: {name:?}"));
        }
        let slot = SaveSlot {
            path: Path::new("saves").join(format!("{name}.json")),
        };
        let save = if !slot.path.exists() {
            None
        } else if fresh {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let backup = slot.path.with_file_name(format!("{name}-{stamp}.json"));
            std::fs::rename(&slot.path, &backup)
                .map_err(|e| format!("couldn't move the old save aside: {e}"))?;
            info!(
                "Starting a new world; the old one is in {}",
                backup.display()
            );
            None
        } else {
            Some(SaveFile::read(&slot.path)?)
        };
        Ok((slot, save, rest))
    }
}

/// Everything in a save.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SaveFile {
    pub version: u32,
    pub seed: u32,
    /// Terrain edits and the bodies they were on.
    pub ops: Vec<LoggedOp>,
    pub clock: f64,
    pub inventory: Vec<f64>,
    pub tailings: f64,
    pub progress: Progress,
    /// Energy in the starter moon's batteries, J.
    pub battery: f64,
    /// In every moon's, J (saves from before there were two moons have
    /// only `battery`).
    #[serde(default)]
    pub batteries: Vec<f64>,
    pub next_excavation: u32,
    pub machines: Vec<SavedMachine>,
    /// Conveyors, as indices into `machines`.
    pub conveyors: Vec<(usize, usize)>,
    pub player: Option<SavedPlayer>,
}

/// A terrain edit in a save. Saves from before there were two moons list
/// bare edits, all on the starter moon.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(untagged)]
pub enum LoggedOp {
    On(BodyId, TerrainOp),
    Starter(TerrainOp),
}

impl LoggedOp {
    fn parts(self) -> (BodyId, TerrainOp) {
        match self {
            LoggedOp::On(b, op) => (b, op),
            LoggedOp::Starter(op) => (STARTER, op),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedMachine {
    pub kind: MachineKind,
    #[serde(default)]
    pub body: BodyId,
    pub pos: [f32; 3],
    /// What it holds, by index into [`Item::ALL`].
    pub input: Vec<(u8, f64)>,
    pub output: Vec<(u8, f64)>,
    /// A converter's chosen recipe (`None` lets it make anything it can).
    pub recipe: Option<usize>,
    /// A drill's direction and where it was built.
    pub drill: Option<([f32; 3], f32)>,
    pub colony: Option<SavedColony>,
    /// A launch pad that ships on its own: shipments sent and the last load.
    #[serde(default)]
    pub auto: Option<(u32, f64)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedColony {
    pub robots: u64,
    pub iron: f64,
    pub radius: f32,
    pub owed: f64,
    pub dug: f64,
    pub depth: f32,
    pub at_core: bool,
    pub done: bool,
    pub levels: [u8; 2],
    pub paid: [f64; 2],
    pub excavation: u32,
    pub centre: [f64; 3],
    pub top: f32,
    pub floor: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedPlayer {
    #[serde(default)]
    pub body: BodyId,
    pub pos: [f32; 3],
    pub forward: [f32; 3],
    pub pitch: f32,
    pub flying: bool,
}

impl SaveFile {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
        let save: SaveFile = serde_json::from_str(&text)
            .map_err(|e| format!("{} isn't a save this game can read: {e}", path.display()))?;
        if save.version != VERSION {
            return Err(format!(
                "{} is from another version of the game (save version {}, this game reads {VERSION})",
                path.display(),
                save.version
            ));
        }
        Ok(save)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }
}

fn stock_out(s: &flow::Stock) -> Vec<(u8, f64)> {
    s.iter()
        .filter_map(|(i, kg)| {
            Item::ALL
                .iter()
                .position(|&x| x == i)
                .map(|n| (n as u8, kg))
        })
        .collect()
}

fn stock_in(s: &mut flow::Stock, v: &[(u8, f64)]) {
    for &(n, kg) in v {
        if let Some(&item) = Item::ALL.get(n as usize) {
            s.add(item, kg);
        }
    }
}

/// A save waiting to be put into the world.
#[derive(Resource)]
pub struct PendingLoad(pub SaveFile);

/// Ask for a save now.
#[derive(Message, Default)]
pub struct SaveNow;

pub struct SavePlugin;

impl Plugin for SavePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SaveNow>().add_systems(
            Update,
            (
                load.run_if(resource_exists::<PendingLoad>),
                (request_save, save).chain(),
            )
                .chain()
                .run_if(is_authority)
                .run_if(resource_exists::<SaveSlot>)
                .run_if(in_state(GameState::Playing)),
        );
        app.add_systems(
            Last,
            save_on_exit
                .run_if(is_authority)
                .run_if(resource_exists::<SaveSlot>),
        );
    }
}

/// F5, the autosave timer, and closing the window all ask for a save.
fn request_save(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut since: Local<f32>,
    mut closing: MessageReader<WindowCloseRequested>,
    mut out: MessageWriter<SaveNow>,
) {
    *since += time.delta_secs();
    let close = closing.read().count() > 0;
    if keys.just_pressed(KeyCode::F5) || *since >= AUTOSAVE_INTERVAL || close {
        *since = 0.0;
        out.write(SaveNow);
    }
}

/// Everything [`save`] reads.
type MachineRow<'a> = (
    Entity,
    &'a Machine,
    &'a Placed,
    &'a Node,
    Option<&'a Drill>,
    Option<&'a ColonyState>,
    Option<&'a OnBody>,
    Option<&'a AutoLaunch>,
);

#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn save(
    mut asked: MessageReader<SaveNow>,
    slot: Res<SaveSlot>,
    planet: Res<PlanetRes>,
    log: Res<TerrainLog>,
    sun: Res<crate::sky::Sun>,
    inventory: Res<Inventory>,
    stats: Res<FactoryStats>,
    grid: Res<crate::power::Grid>,
    next: Res<NextExcavation>,
    factory: Res<FactoryRes>,
    progress: Query<&Progress, With<TeamStats>>,
    machines: Query<MachineRow>,
    conveyors: Query<&Conveyor>,
    player: Query<&Player>,
    mut tool: ResMut<Tool>,
) {
    if asked.read().count() == 0 {
        return;
    }
    let save = snapshot(
        &planet,
        &log,
        &sun,
        &inventory,
        &stats,
        &grid,
        &next,
        &factory,
        progress.single().ok(),
        &machines,
        &conveyors,
        player.single().ok(),
    );
    match save.write(&slot.path) {
        Ok(()) => {
            info!("Saved to {}", slot.path.display());
            tool.last_action = format!("Saved to {}", slot.path.display());
        }
        Err(e) => {
            error!("Couldn't save: {e}");
            tool.last_action = format!("COULDN'T SAVE: {e}");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn snapshot(
    planet: &PlanetRes,
    log: &TerrainLog,
    sun: &crate::sky::Sun,
    inventory: &Inventory,
    stats: &FactoryStats,
    grid: &crate::power::Grid,
    next: &NextExcavation,
    factory: &FactoryRes,
    progress: Option<&Progress>,
    machines: &Query<MachineRow>,
    conveyors: &Query<&Conveyor>,
    player: Option<&Player>,
) -> SaveFile {
    let mut index = std::collections::HashMap::new();
    let mut saved = Vec::new();
    for (e, m, placed, node, drill, colony, body, auto) in machines {
        let n = factory.node(node.0);
        index.insert(e, saved.len());
        saved.push(SavedMachine {
            kind: m.kind,
            body: body.map_or(STARTER, |b| b.0),
            pos: placed.pos,
            input: n.map(|n| stock_out(&n.input)).unwrap_or_default(),
            output: n.map(|n| stock_out(&n.output)).unwrap_or_default(),
            recipe: n.and_then(|n| match &n.kind {
                flow::NodeKind::Converter { selected, .. } => *selected,
                _ => None,
            }),
            drill: drill.map(|d| (d.dir.into(), d.built_at)),
            auto: auto.map(|a| (a.sent, a.last)),
            colony: colony.map(|s| SavedColony {
                robots: s.colony.robots,
                iron: s.colony.iron,
                radius: s.colony.radius,
                owed: s.colony.owed,
                dug: s.colony.dug,
                depth: s.colony.depth,
                at_core: s.colony.at_core,
                done: s.colony.done,
                levels: s.upgrades.level,
                paid: s.upgrades.paid,
                excavation: s.excavation,
                centre: s.centre.into(),
                top: s.top,
                floor: s.floor,
            }),
        });
    }
    let conveyors = conveyors
        .iter()
        .filter_map(|c| Some((*index.get(&c.from)?, *index.get(&c.to)?)))
        .collect();
    SaveFile {
        version: VERSION,
        seed: planet.seed(),
        ops: log.ops.iter().map(|&(b, op)| LoggedOp::On(b, op)).collect(),
        clock: sun.t,
        inventory: inventory.0.0.to_vec(),
        tailings: stats.tailings,
        progress: progress.cloned().unwrap_or_default(),
        battery: grid.bodies[STARTER as usize].stored,
        batteries: grid.bodies.iter().map(|g| g.stored).collect(),
        next_excavation: next.0,
        machines: saved,
        conveyors,
        player: player.map(|p| SavedPlayer {
            body: planet.here,
            pos: p.pos.into(),
            forward: p.forward.into(),
            pitch: p.pitch,
            flying: p.flying,
        }),
    }
}

/// Saves when the app is quitting some other way (Ctrl+C aside).
#[allow(clippy::too_many_arguments)]
fn save_on_exit(
    mut exit: MessageReader<AppExit>,
    slot: Res<SaveSlot>,
    planet: Res<PlanetRes>,
    log: Res<TerrainLog>,
    sun: Res<crate::sky::Sun>,
    inventory: Res<Inventory>,
    stats: Res<FactoryStats>,
    grid: Res<crate::power::Grid>,
    next: Res<NextExcavation>,
    factory: Res<FactoryRes>,
    progress: Query<&Progress, With<TeamStats>>,
    machines: Query<MachineRow>,
    conveyors: Query<&Conveyor>,
    player: Query<&Player>,
    state: Res<State<GameState>>,
) {
    if exit.read().count() == 0 || *state.get() != GameState::Playing {
        return;
    }
    let save = snapshot(
        &planet,
        &log,
        &sun,
        &inventory,
        &stats,
        &grid,
        &next,
        &factory,
        progress.single().ok(),
        &machines,
        &conveyors,
        player.single().ok(),
    );
    match save.write(&slot.path) {
        Ok(()) => info!("Saved to {} on the way out", slot.path.display()),
        Err(e) => error!("Couldn't save on the way out: {e}"),
    }
}

/// Puts a loaded save into the world, once, after the new world is set up.
#[allow(clippy::too_many_arguments)]
fn load(
    mut commands: Commands,
    pending: Res<PendingLoad>,
    mut planet: ResMut<PlanetRes>,
    mut log: ResMut<TerrainLog>,
    mut edited: MessageWriter<TerrainEdited>,
    mut sun: ResMut<crate::sky::Sun>,
    mut inventory: ResMut<Inventory>,
    mut stats: ResMut<FactoryStats>,
    mut grid: ResMut<crate::power::Grid>,
    mut next: ResMut<NextExcavation>,
    mut factory: ResMut<FactoryRes>,
    mut progress: Query<&mut Progress, With<TeamStats>>,
    mut player: Query<&mut Player>,
    mut tool: ResMut<Tool>,
) {
    let Ok(mut team_progress) = progress.single_mut() else {
        return; // the shared entity isn't spawned yet
    };
    let save = &pending.0;
    let started = std::time::Instant::now();
    log.ops.clear();
    for op in &save.ops {
        let (body, op) = op.parts();
        if (body as usize) < planet.bodies.len() {
            log.record(body, op);
        }
    }
    for &(body, op) in &log.ops {
        op.apply(planet.body_mut(body));
    }
    if let Some(p) = &save.player
        && (p.body as usize) < planet.bodies.len()
    {
        planet.here = p.body;
    }
    for body in 0..planet.bodies.len() as BodyId {
        edited.write(TerrainEdited {
            rescale: 1.0,
            body,
            dir: DVec3::Y,
            angle: std::f64::consts::PI,
        });
    }
    sun.t = save.clock;
    for (i, kg) in save.inventory.iter().enumerate() {
        if let Some(v) = inventory.0.0.get_mut(i) {
            *v = *kg;
        }
    }
    stats.tailings = save.tailings;
    for (i, g) in grid.bodies.iter_mut().enumerate() {
        g.stored = match save.batteries.get(i) {
            Some(&j) => j,
            None if i == STARTER as usize => save.battery,
            None => 0.0,
        };
    }
    next.0 = save.next_excavation;
    *team_progress = save.progress.clone();

    let mut entities = Vec::new();
    for m in &save.machines {
        let body = if (m.body as usize) < planet.bodies.len() {
            m.body
        } else {
            STARTER
        };
        let (e, node) = spawn_machine(
            &mut commands,
            &mut factory,
            &planet,
            body,
            m.kind,
            Vec3::from(m.pos),
        );
        // spawn_machine stands it on the ground; keep where it was.
        commands.entity(e).insert(Placed { pos: m.pos });
        if let Some(n) = factory.node_mut(node) {
            stock_in(&mut n.input, &m.input);
            stock_in(&mut n.output, &m.output);
        }
        // Only converters have recipes; this does nothing to the rest.
        factory.select_recipe(node, m.recipe);
        if let Some((dir, built_at)) = m.drill {
            commands
                .entity(e)
                .insert(Drill::restored(Vec3::from(dir), built_at));
        }
        if let Some((sent, last)) = m.auto {
            commands.entity(e).insert(AutoLaunch { sent, last });
        }
        if let Some(c) = &m.colony {
            let upgrades = Upgrades {
                level: c.levels,
                paid: c.paid,
            };
            let mut colony = Colony::new(upgrades.apply(Params::default()), c.robots);
            colony.iron = c.iron;
            colony.radius = c.radius;
            colony.owed = c.owed;
            colony.dug = c.dug;
            colony.depth = c.depth;
            colony.at_core = c.at_core;
            colony.done = c.done;
            let state = ColonyState {
                colony,
                upgrades,
                excavation: c.excavation,
                centre: DVec3::from(c.centre),
                top: c.top,
                floor: c.floor,
                timer: 0.0,
            };
            let view = view_of(&state);
            commands.entity(e).insert((state, view));
        }
        entities.push((e, node));
    }
    for &(a, b) in &save.conveyors {
        let (Some(&(ea, na)), Some(&(eb, nb))) = (entities.get(a), entities.get(b)) else {
            continue;
        };
        if let Some(edge) = factory.connect(na, nb, crate::factory::CONVEYOR_CAPACITY) {
            spawn_conveyor(&mut commands, edge, save.machines[a].body, ea, eb);
        }
    }
    if let (Some(p), Ok(mut player)) = (&save.player, player.single_mut()) {
        player.pos = Vec3::from(p.pos);
        player.forward = Vec3::from(p.forward);
        player.pitch = p.pitch;
        player.flying = p.flying;
        player.vel = Vec3::ZERO;
    }
    info!(
        "Loaded a world with {} terrain edits and {} machines in {:.1} s",
        log.ops.len(),
        save.machines.len(),
        started.elapsed().as_secs_f32()
    );
    tool.last_action = "Welcome back".into();
    commands.remove_resource::<PendingLoad>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_round_trip_through_json() {
        let save = SaveFile {
            version: VERSION,
            seed: 7,
            ops: vec![LoggedOp::On(
                1,
                TerrainOp::Excavate {
                    id: 0,
                    centre: [0.0, 1.0, 0.0],
                    radius: 20.0,
                    floor: 900.0,
                },
            )],
            clock: 123.5,
            inventory: vec![1.0, 2.0],
            tailings: 3.0,
            progress: Progress {
                reached: 2,
                launched: 5e6,
                ..default()
            },
            battery: 1e9,
            batteries: vec![1e9, 5e8],
            next_excavation: 1,
            machines: vec![SavedMachine {
                kind: MachineKind::Assembler,
                body: 1,
                pos: [0.0, 1000.0, 0.0],
                input: vec![(3, 12.5)],
                output: vec![],
                recipe: Some(1),
                drill: None,
                colony: None,
                auto: Some((3, 8_000.0)),
            }],
            conveyors: vec![(0, 0)],
            player: None,
        };
        let dir = std::env::temp_dir().join(format!("mega-save-test-{}", std::process::id()));
        let path = dir.join("w.json");
        save.write(&path).unwrap();
        assert_eq!(SaveFile::read(&path).unwrap(), save);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Saves from before the second moon list bare edits and no bodies:
    /// everything is on the starter moon.
    #[test]
    fn old_saves_are_on_the_starter_moon() {
        let old = r#"{"version":1,"seed":7,"ops":[{"Dig":{"centre":[0,1000,0],"radius":3,"depth":1}}],
            "clock":0,"inventory":[],"tailings":0,"progress":{"reached":0,"paid":[0,0,0,0],"launched":0,"launch_rate":0},
            "battery":0,"next_excavation":0,
            "machines":[{"kind":"Drill","pos":[0,1000,0],"input":[],"output":[],"recipe":null,"drill":null,"colony":null}],
            "conveyors":[],"player":{"pos":[0,1001,0],"forward":[1,0,0],"pitch":0,"flying":false}}"#;
        let save: SaveFile = serde_json::from_str(old).unwrap();
        assert!(matches!(
            save.ops[0].parts(),
            (STARTER, TerrainOp::Dig { .. })
        ));
        assert_eq!(save.machines[0].body, STARTER);
        assert_eq!(save.player.unwrap().body, STARTER);
    }
}
