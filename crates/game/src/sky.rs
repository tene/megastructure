//! The sun, and the Dyson swarm the team builds around it. Both sit far
//! off in the sky and follow the camera, so they look infinitely distant.
//! The moon spins, so the whole sky turns overhead once a day: the world
//! clock is the host's and is shared with everyone.
//! None of it casts shadows: the sun disc sits right in the sunlight's
//! path, so it would throw a big round shadow that follows the player.

use crate::net::GameState;
use crate::player::Player;
use crate::progress::Progress;
use crate::terrain::PlanetRes;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Direction from the world to the sun at midnight on the clock's first
/// day, in the moon's own frame; it turns about the spin axis (+Y) from
/// there. Its height above the equator is the axial tilt (about 20
/// degrees, at solstice).
pub const SUN_DIR: Vec3 = Vec3::new(0.8, 0.35, 0.5);
/// One day (sunrise to sunrise), seconds of game time.
pub const DAY_LENGTH: f64 = 24.0 * 60.0;
/// How far away the sky is drawn; inside the camera's far plane.
const SKY_DISTANCE: f32 = 15_000.0;
/// The sun's drawn radius at that distance (about 3 degrees across:
/// bigger than our sun looks from Earth, so it reads at a glance).
const SUN_RADIUS: f32 = 500.0;
/// Collectors drawn when the whole core has been launched.
const COLLECTORS: usize = 900;
/// Orbits the collectors are spread over, each tilted differently.
const RINGS: usize = 9;

pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Sun::starting())
            .add_systems(Startup, spawn_sky)
            .add_systems(
                Update,
                (tick_clock, (follow_camera, move_sunlight, show_swarm))
                    .chain()
                    .run_if(in_state(GameState::Playing)),
            );
    }
}

#[derive(Component)]
struct Sky;

/// One collector: its ring and its place along it.
#[derive(Component)]
struct Collector {
    index: usize,
    ring: usize,
    phase: f32,
}

fn sun_dir() -> Vec3 {
    SUN_DIR.normalize()
}

/// How far the moon has turned at time `t`, as a rotation of the sky.
pub fn spin(t: f64) -> Quat {
    let turns = (t / DAY_LENGTH).fract();
    Quat::from_rotation_y(-(turns * std::f64::consts::TAU) as f32)
}

/// Direction to the sun at time `t`.
pub fn sun_dir_at(t: f64) -> Vec3 {
    spin(t) * sun_dir()
}

/// The world clock (seconds of game time) and where the sun is.
#[derive(Resource, Clone, Copy)]
pub struct Sun {
    pub t: f64,
    pub dir: Vec3,
}

impl Sun {
    /// `MEGA_CLOCK=seconds` starts at another time of day, for testing.
    fn starting() -> Self {
        let t = std::env::var("MEGA_CLOCK")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        Self {
            t,
            dir: sun_dir_at(t),
        }
    }

    /// Hours on a 24-hour clock face, 12 at local noon at `up`.
    pub fn local_hour(&self, up: Vec3) -> f32 {
        // The sun's hour angle: how far round the spin axis it is from us.
        let flat = |v: Vec3| Vec2::new(v.x, v.z).normalize_or_zero();
        let (a, b) = (flat(up), flat(self.dir));
        let angle = (a.perp_dot(b)).atan2(a.dot(b));
        (12.0 + angle.to_degrees() / 15.0).rem_euclid(24.0)
    }
}

/// The host's clock, for everyone. Replicated, with the team stats.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldClock {
    pub t: f64,
}

/// Everyone: runs the clock. The host's is the true one; others follow
/// it, running on between updates.
fn tick_clock(
    time: Res<Time>,
    role: Res<crate::net::Role>,
    mut sun: ResMut<Sun>,
    mut clock: Query<&mut WorldClock>,
) {
    sun.t += time.delta_secs_f64();
    if let Ok(mut c) = clock.single_mut() {
        if matches!(*role, crate::net::Role::Client) {
            if c.is_changed() {
                sun.t = c.t;
            }
        } else if (sun.t - c.t).abs() >= 1.0 {
            c.t = sun.t;
        }
    }
    sun.dir = sun_dir_at(sun.t);
}

fn move_sunlight(sun: Res<Sun>, mut light: Query<&mut Transform, With<DirectionalLight>>) {
    for mut tf in &mut light {
        *tf = Transform::default().looking_to(-sun.dir, Vec3::Y);
    }
}

fn spawn_sky(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let sun = materials.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.93, 0.75),
        unlit: true,
        ..default()
    });
    let halo = materials.add(StandardMaterial {
        base_color: Color::srgba(1.0, 0.85, 0.55, 0.3),
        unlit: true,
        alpha_mode: AlphaMode::Add,
        ..default()
    });
    let collector = materials.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.75, 0.35),
        unlit: true,
        ..default()
    });
    let ball = meshes.add(Sphere::new(1.0).mesh().uv(48, 24));
    let chip = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let centre = sun_dir() * SKY_DISTANCE;
    commands
        .spawn((Sky, Transform::default(), Visibility::default()))
        .with_children(|c| {
            c.spawn((
                Mesh3d(ball.clone()),
                MeshMaterial3d(sun),
                NotShadowCaster,
                Transform::from_translation(centre).with_scale(Vec3::splat(SUN_RADIUS)),
            ));
            c.spawn((
                Mesh3d(ball),
                MeshMaterial3d(halo),
                NotShadowCaster,
                Transform::from_translation(centre).with_scale(Vec3::splat(SUN_RADIUS * 1.6)),
            ));
            for index in 0..COLLECTORS {
                c.spawn((
                    Collector {
                        index,
                        ring: index % RINGS,
                        phase: (index as f32 * 0.618_034).fract() * std::f32::consts::TAU,
                    },
                    Mesh3d(chip.clone()),
                    MeshMaterial3d(collector.clone()),
                    NotShadowCaster,
                    Transform::from_translation(centre).with_scale(Vec3::splat(40.0)),
                    Visibility::Hidden,
                ));
            }
        });
}

fn follow_camera(
    sun: Res<Sun>,
    players: Query<&Transform, (With<Player>, Without<Sky>)>,
    mut sky: Query<&mut Transform, With<Sky>>,
) {
    let (Ok(cam), Ok(mut sky)) = (players.single(), sky.single_mut()) else {
        return;
    };
    sky.translation = cam.translation;
    sky.rotation = spin(sun.t);
}

/// How much of the swarm is built, 0 to 1: a log scale from the first
/// tonne to the whole core, so every launch shows.
pub fn swarm_fraction(launched: f64, whole_core: f64) -> f32 {
    if launched < 1_000.0 {
        return 0.0;
    }
    let f = (launched / 1_000.0).log10() / (whole_core / 1_000.0).log10().max(1.0);
    f.clamp(0.0, 1.0) as f32
}

/// Shows as many collectors as the team has launched, circling the sun.
fn show_swarm(
    time: Res<Time>,
    planet: Res<PlanetRes>,
    progress: Query<&Progress>,
    mut collectors: Query<(&Collector, &mut Transform, &mut Visibility)>,
) {
    let launched = progress.single().map_or(0.0, |p| p.launched);
    let shown =
        (swarm_fraction(launched, planet.initial_core_mass()) * COLLECTORS as f32).ceil() as usize;
    let sun = sun_dir();
    let u = sun.any_orthonormal_vector();
    let t = time.elapsed_secs();
    for (c, mut tf, mut vis) in &mut collectors {
        let want = if c.index < shown {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        if want == Visibility::Hidden {
            continue;
        }
        // Each ring is a circle around the sun, tilted out of the sky
        // plane by its own angle, so together they make a loose shell.
        let tilt = c.ring as f32 / RINGS as f32 * std::f32::consts::PI;
        let axis = (sun * tilt.cos() + u * tilt.sin() * 0.85).normalize();
        let a = axis.any_orthonormal_vector();
        let b = axis.cross(a);
        let radius = SUN_RADIUS * (2.2 + 0.5 * (c.ring % 3) as f32);
        let angle = c.phase + t * (0.05 + 0.01 * (c.ring % 4) as f32);
        let offset = (a * angle.cos() + b * angle.sin()) * radius;
        // Flatten the depth toward us so the shell reads as a halo.
        let offset = offset - sun * offset.dot(sun) * 0.7;
        tf.translation = sun * SKY_DISTANCE + offset;
        tf.rotation = Quat::from_rotation_arc(Vec3::Y, axis);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sun_goes_round_once_a_day() {
        let a = sun_dir_at(0.0);
        let b = sun_dir_at(DAY_LENGTH / 2.0);
        assert!(a.dot(b) < 0.0);
        assert!(sun_dir_at(DAY_LENGTH).distance(a) < 1e-5);
        // The tilt keeps the sun's height above the equator.
        assert!((a.y - b.y).abs() < 1e-5);
        // Noon where the sun is overhead, midnight opposite.
        let sun = Sun { t: 0.0, dir: a };
        let flat = Vec3::new(a.x, 0.0, a.z).normalize();
        assert!((sun.local_hour(flat) - 12.0).abs() < 0.01);
        assert!(
            (sun.local_hour(-flat) - 0.0)
                .abs()
                .min((sun.local_hour(-flat) - 24.0).abs())
                < 0.01
        );
    }

    #[test]
    fn swarm_grows_with_launches() {
        let core = 8.0e11;
        assert_eq!(swarm_fraction(0.0, core), 0.0);
        let a = swarm_fraction(1.0e7, core);
        let b = swarm_fraction(1.0e9, core);
        assert!(0.0 < a && a < b && b < 1.0);
        assert_eq!(swarm_fraction(core, core), 1.0);
    }
}
