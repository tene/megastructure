//! First-person walking on a round world, plus the dig tool.
//!
//! "Down" is always toward the planet centre. The player keeps a forward
//! vector in the local tangent plane, so walking around the moon never flips
//! the view. Gravity comes from the planet's remaining mass.

use crate::net::{DigRequest, GameState, TeamStats, is_authority};
use crate::terrain::{LodFocus, PlanetRes, TerrainEdited, TerrainLog, TerrainOp, edit_terrain};
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use bevy_replicon::prelude::*;
use planet::{Material, Resource, ScanResult, Yield};

pub const EYE_HEIGHT: f32 = 1.7;
const WALK_SPEED: f32 = 5.0;
const SPRINT_SPEED: f32 = 14.0;
const FLY_SPEED: f32 = 30.0;
const FLY_FAST_SPEED: f32 = 200.0;
const JUMP_SPEED: f32 = 3.5;
const MOUSE_SENSITIVITY: f32 = 0.0025;
const HAND_REACH: f32 = 12.0;
const FLY_REACH: f32 = 600.0;
const DIG_INTERVAL: f32 = 0.15;
/// How deep the handheld scanner sees. Upgrades will raise this.
pub const SCAN_RANGE: f32 = 60.0;
/// How far the scanner's anomaly sensor reaches.
pub const SENSOR_RANGE: f32 = 400.0;

pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Inventory>()
            .init_resource::<Tool>()
            .add_observer(on_dig)
            .add_systems(Startup, gizmos_on_top)
            .add_systems(
                Update,
                (
                    grab_cursor,
                    look,
                    adjust_tool,
                    move_player,
                    use_tool,
                    draw_target,
                )
                    .chain()
                    .run_if(in_state(GameState::Playing)),
            )
            .add_systems(
                PostUpdate,
                publish_team_stats
                    .run_if(is_authority)
                    .run_if(in_state(GameState::Playing)),
            );
    }
}

/// Everything the team has dug up by hand, in kg. Host only; players see
/// [`TeamStats`].
#[derive(Resource, Default)]
pub struct Inventory(pub Yield);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolMode {
    Dig,
    Scan,
    Build(crate::factory::MachineKind),
    /// Placing conveyors between machines.
    Link,
}

#[derive(Resource)]
pub struct Tool {
    pub mode: ToolMode,
    /// Latest scanner reading, while scanning.
    pub scan: Option<ScanResult>,
    /// Strongest ore anomaly nearby, while scanning.
    pub anomaly: Option<planet::Anomaly>,
    pub radius: f32,
    pub cooldown: f32,
    /// Machine under the cursor, if any.
    pub hover_machine: Option<Entity>,
    /// First machine picked for a new conveyor.
    pub link_from: Option<Entity>,
    /// Where the tool is pointing, if at the ground.
    pub target: Option<Vec3>,
    pub target_material: Option<Material>,
    /// Running totals for the HUD.
    pub last_action: String,
}

impl Default for Tool {
    fn default() -> Self {
        Self {
            mode: ToolMode::Dig,
            scan: None,
            anomaly: None,
            radius: 3.0,
            cooldown: 0.0,
            hover_machine: None,
            link_from: None,
            target: None,
            target_material: None,
            last_action: String::new(),
        }
    }
}

#[derive(Component)]
pub struct Player {
    /// Feet position, planet-centred.
    pub pos: Vec3,
    pub vel: Vec3,
    /// Unit vector in the local tangent plane.
    pub forward: Vec3,
    pub pitch: f32,
    pub grounded: bool,
    pub flying: bool,
}

impl Player {
    pub fn up(&self) -> Vec3 {
        self.pos.normalize()
    }

    pub fn eye(&self) -> Vec3 {
        self.pos + self.up() * EYE_HEIGHT
    }

    pub fn right(&self) -> Vec3 {
        self.forward.cross(self.up()).normalize()
    }

    pub fn look_dir(&self) -> Vec3 {
        Quat::from_axis_angle(self.right(), self.pitch) * self.forward
    }
}

/// Spawns the player and camera standing on the surface in direction `dir`.
pub fn spawn_player(
    commands: &mut Commands,
    planet: &PlanetRes,
    dir: Vec3,
    flying: bool,
    height: f32,
    pitch: f32,
) {
    let up = dir.normalize();
    let ground = planet.height_at_dir(up.as_dvec3());
    let forward = up.any_orthonormal_vector();
    let player = Player {
        pos: up * (ground + height),
        vel: Vec3::ZERO,
        forward,
        pitch,
        grounded: false,
        flying,
    };
    let eye = player.eye();
    let look = player.look_dir();
    commands.spawn((
        Camera3d::default(),
        Projection::Perspective(PerspectiveProjection {
            near: 0.05,
            far: 20_000.0,
            fov: 75f32.to_radians(),
            ..default()
        }),
        Transform::from_translation(eye).looking_to(look, up),
        player,
        LodFocus,
    ));
}

fn grab_cursor(
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut tool: ResMut<Tool>,
) {
    let Ok(mut cursor) = cursor.single_mut() else {
        return;
    };
    if mouse.just_pressed(MouseButton::Left) && cursor.grab_mode == CursorGrabMode::None {
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
        // The click that grabs the cursor should not also dig.
        tool.cooldown = 0.4;
    }
    if keys.just_pressed(KeyCode::Escape) {
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    }
}

fn cursor_grabbed(cursor: &Query<&mut CursorOptions, With<PrimaryWindow>>) -> bool {
    cursor
        .single()
        .is_ok_and(|c| c.grab_mode != CursorGrabMode::None)
}

fn look(
    motion: Res<AccumulatedMouseMotion>,
    cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    mut players: Query<&mut Player>,
) {
    if !cursor_grabbed(&cursor) {
        return;
    }
    let d = motion.delta;
    for mut p in &mut players {
        let up = p.up();
        p.forward = Quat::from_axis_angle(up, -d.x * MOUSE_SENSITIVITY) * p.forward;
        p.pitch = (p.pitch - d.y * MOUSE_SENSITIVITY).clamp(-1.5, 1.5);
    }
}

fn adjust_tool(
    scroll: Res<AccumulatedMouseScroll>,
    keys: Res<ButtonInput<KeyCode>>,
    mut tool: ResMut<Tool>,
) {
    // Note f32::signum(0.0) is 1.0, so compare explicitly.
    let mut steps = (scroll.delta.y > 0.0) as i32 - (scroll.delta.y < 0.0) as i32;
    if keys.just_pressed(KeyCode::BracketRight) || keys.just_pressed(KeyCode::Equal) {
        steps += 1;
    }
    if keys.just_pressed(KeyCode::BracketLeft) || keys.just_pressed(KeyCode::Minus) {
        steps -= 1;
    }
    if keys.just_pressed(KeyCode::Digit1) {
        tool.mode = ToolMode::Dig;
    }
    if keys.just_pressed(KeyCode::Digit2) {
        tool.mode = ToolMode::Scan;
    }
    use crate::factory::MachineKind;
    for (key, kind) in [
        (KeyCode::Digit3, MachineKind::Drill),
        (KeyCode::Digit4, MachineKind::Smelter),
        (KeyCode::Digit5, MachineKind::Storage),
        (KeyCode::Digit7, MachineKind::Hub),
        (KeyCode::Digit8, MachineKind::Driver),
        (KeyCode::Digit9, MachineKind::Loop),
        (KeyCode::Digit0, MachineKind::Assembler),
        (KeyCode::KeyP, MachineKind::Solar),
        (KeyCode::KeyB, MachineKind::Battery),
        (KeyCode::KeyL, MachineKind::Pad),
        (KeyCode::KeyG, MachineKind::Receiver),
    ] {
        if keys.just_pressed(key) {
            tool.mode = ToolMode::Build(kind);
        }
    }
    if keys.just_pressed(KeyCode::Digit6) {
        tool.mode = ToolMode::Link;
    }
    if !matches!(tool.mode, ToolMode::Link) {
        tool.link_from = None;
    }
    if steps != 0 {
        tool.radius = (tool.radius * 1.25f32.powi(steps)).clamp(0.5, 80.0);
    }
}

fn move_player(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    planet: Res<PlanetRes>,
    mut players: Query<(&mut Player, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.05);
    for (mut p, mut tf) in &mut players {
        if keys.just_pressed(KeyCode::KeyF) {
            p.flying = !p.flying;
            p.vel = Vec3::ZERO;
        }
        // Keep the forward vector tangent as we move around the sphere.
        let up = p.up();
        p.forward = (p.forward - up * p.forward.dot(up)).normalize_or(up.any_orthonormal_vector());
        let right = p.right();

        let axis = |pos: KeyCode, neg: KeyCode| {
            keys.pressed(pos) as i32 as f32 - keys.pressed(neg) as i32 as f32
        };
        let fwd = axis(KeyCode::KeyW, KeyCode::KeyS);
        let side = axis(KeyCode::KeyD, KeyCode::KeyA);
        let fast = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);

        if p.flying {
            let vert = axis(KeyCode::Space, KeyCode::ControlLeft);
            let wish = p.look_dir() * fwd + right * side + up * vert;
            let speed = if fast { FLY_FAST_SPEED } else { FLY_SPEED };
            p.vel = wish.normalize_or_zero() * speed;
        } else {
            let wish = (p.forward * fwd + right * side).normalize_or_zero();
            let speed = if fast { SPRINT_SPEED } else { WALK_SPEED };
            let radial = p.vel.dot(up);
            if p.grounded {
                p.vel = wish * speed + up * radial.max(0.0);
                if keys.just_pressed(KeyCode::Space) {
                    p.vel += up * JUMP_SPEED;
                }
            } else {
                // A little air control.
                let tangential = p.vel - up * radial;
                p.vel = tangential.lerp(wish * speed, (dt * 2.0).min(1.0)) + up * radial;
            }
            let g = planet.gravity_at(p.pos.length() as f64) as f32;
            p.vel -= up * g * dt;
        }

        let vel = p.vel;
        p.pos += vel * dt;

        // Stand on the ground.
        let up = p.up();
        let ground = planet.height_at_dir(up.as_dvec3());
        let r = p.pos.length();
        if r <= ground {
            p.pos = up * ground;
            let radial = p.vel.dot(up);
            if radial < 0.0 {
                p.vel -= up * radial;
            }
            p.grounded = !p.flying;
        } else {
            p.grounded = !p.flying && r - ground < 0.05;
        }

        *tf = Transform::from_translation(p.eye()).looking_to(p.look_dir(), up);
    }
}

fn use_tool(
    mut commands: Commands,
    time: Res<Time>,
    mouse: Res<ButtonInput<MouseButton>>,
    cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    planet: Res<PlanetRes>,
    players: Query<&Player>,
    mut tool: ResMut<Tool>,
) {
    let Ok(p) = players.single() else { return };
    let reach = if p.flying { FLY_REACH } else { HAND_REACH };
    tool.target = planet.raycast(p.eye(), p.look_dir(), reach);
    tool.target_material = tool
        .target
        .and_then(|t| planet.material_at_point(t - t.normalize() * 0.05));
    tool.cooldown -= time.delta_secs();
    tool.scan = match (tool.mode, tool.target) {
        (ToolMode::Scan, Some(t)) => Some(planet.scan(t, p.look_dir(), SCAN_RANGE)),
        _ => None,
    };
    tool.anomaly = match tool.mode {
        ToolMode::Scan => planet.anomaly(p.eye(), SENSOR_RANGE),
        _ => None,
    };
    if tool.mode != ToolMode::Dig {
        return;
    }

    if !cursor_grabbed(&cursor) {
        return;
    }
    let digging = mouse.pressed(MouseButton::Left);
    let dumping = mouse.pressed(MouseButton::Right);
    if !(digging || dumping) || tool.cooldown > 0.0 {
        return;
    }
    let Some(target) = tool.target else { return };
    tool.cooldown = DIG_INTERVAL;
    commands.client_trigger(DigRequest {
        target: target.into(),
        body: planet.here,
        radius: tool.radius,
        dump: !digging,
    });
}

/// Host: digs or dumps for a player.
fn on_dig(
    req: On<FromClient<DigRequest>>,
    mut commands: Commands,
    planet: Option<ResMut<PlanetRes>>,
    mut log: ResMut<TerrainLog>,
    mut inventory: ResMut<Inventory>,
    mut edited: MessageWriter<TerrainEdited>,
) {
    let Some(mut planet) = planet else { return };
    if req.body as usize >= planet.bodies.len() {
        return;
    }
    let centre = req.target;
    let radius = req.radius.clamp(0.5, 80.0);
    let step = (radius * 0.35).max(0.5);
    let text = if !req.dump {
        let op = TerrainOp::Dig {
            centre,
            radius,
            depth: step,
        };
        let r = edit_terrain(&mut planet, req.body, &mut log, &mut edited, op);
        inventory.0.add_all(&r.mined);
        format!("Dug {}", format_mass(r.mined.total()))
    } else {
        let have = inventory.0.get(Resource::Regolith);
        if have <= 0.0 {
            "No regolith to dump: dig some first".into()
        } else {
            let op = TerrainOp::Dump {
                centre,
                radius,
                height: step,
            };
            let r = edit_terrain(&mut planet, req.body, &mut log, &mut edited, op);
            inventory.0.add(Resource::Regolith, -r.placed_kg.min(have));
            format!("Dumped {}", format_mass(r.placed_kg))
        }
    };
    crate::net::reply(&mut commands, req.client_id, text);
}

/// Host: copies the team's totals into the replicated [`TeamStats`].
fn publish_team_stats(
    inventory: Res<Inventory>,
    stats: Res<crate::factory::FactoryStats>,
    mut team: Query<&mut TeamStats>,
) {
    if !(inventory.is_changed() || stats.is_changed()) {
        return;
    }
    let Ok(mut team) = team.single_mut() else {
        return;
    };
    let new = TeamStats {
        mined: inventory.0.0,
        tailings: stats.tailings,
    };
    if *team != new {
        *team = new;
    }
}

/// Draw tool markers and scanner hits through the terrain.
fn gizmos_on_top(mut store: ResMut<GizmoConfigStore>) {
    store.config_mut::<DefaultGizmoConfigGroup>().0.depth_bias = -1.0;
}

fn draw_target(tool: Res<Tool>, players: Query<&Player>, mut gizmos: Gizmos) {
    // A compass needle in front of you, pointing along the ground toward the
    // strongest anomaly.
    if let (Some(a), Ok(p)) = (tool.anomaly, players.single()) {
        let up = p.up();
        let to = a.centre - p.eye();
        let flat = (to - up * to.dot(up)).normalize_or_zero();
        let base = p.eye() + p.forward * 2.0 - up * 0.6;
        let c = crate::palette::ore_color(a.kind);
        gizmos.arrow(base, base + flat * 0.7, c);
    }
    if let Some(scan) = &tool.scan {
        for kind in planet::OreKind::ALL {
            if let Some(hit) = scan.get(kind) {
                let c = crate::palette::ore_color(kind);
                gizmos.sphere(
                    Isometry3d::from_translation(hit.point),
                    0.3 + 2.0 * hit.grade,
                    c,
                );
            }
        }
        if tool.mode == ToolMode::Scan {
            return;
        }
    }
    if tool.mode != ToolMode::Dig {
        return;
    }
    if let Some(t) = tool.target {
        let up = t.normalize();
        let iso = Isometry3d::new(t + up * 0.05, Quat::from_rotation_arc(Vec3::Z, up));
        gizmos
            .circle(iso, tool.radius, Color::srgb(1.0, 0.85, 0.2))
            .resolution(48);
    }
}

pub fn format_mass(kg: f64) -> String {
    let a = kg.abs();
    if a >= 1e12 {
        format!("{:.2} Gt", kg / 1e12)
    } else if a >= 1e9 {
        format!("{:.2} Mt", kg / 1e9)
    } else if a >= 1e6 {
        format!("{:.2} kt", kg / 1e6)
    } else if a >= 1e3 {
        format!("{:.1} t", kg / 1e3)
    } else {
        format!("{kg:.0} kg")
    }
}
