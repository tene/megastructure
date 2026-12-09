//! The sky: the star, the gas giant our moon orbits, and the Dyson swarm
//! the team builds. Everything sits far off and follows the camera, so it
//! looks infinitely distant.
//!
//! Where things are comes from real orbits (see the `orbit` crate): the
//! giant goes round the star, the moon goes round the giant, and the moon
//! spins on its own tilted axis. The day is the spin against the star;
//! seasons come from the tilt as the giant goes round; and once an orbit
//! the giant passes in front of the star, eclipsing it. The world clock is
//! the host's and is shared with everyone.
//!
//! None of it casts shadows: the sun disc sits right in the sunlight's
//! path, so it would throw a big round shadow that follows the player.

use crate::net::GameState;
use crate::player::Player;
use crate::progress::Progress;
use crate::terrain::{BodyId, PlanetRes};
use bevy::light::NotShadowCaster;
use bevy::math::DVec3;
use bevy::prelude::*;
use orbit::{Body, Orbit, Spin, System};
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};
use std::sync::LazyLock;

/// Direction to the sun at time zero, in the moon's own frame (+Y is the
/// spin axis): the moon's spin starts where this holds, so a new game
/// begins in the morning. Its height above the equator matches the axial
/// tilt, since the game starts at midsummer.
pub const SUN_DIR: Vec3 = Vec3::new(0.8, 0.35, 0.5);
/// The moon's spin: one turn against the stars, s. The solar day is a
/// little longer, since the moon also moves round the star.
pub const MOON_SPIN: f64 = 24.0 * 60.0;
/// The moon's axial tilt, radians (about 20 degrees, like SUN_DIR).
const MOON_TILT: f64 = 0.357;
/// The giant's year (once round the star), s.
pub const YEAR: f64 = 8.0 * 3600.0;
/// The moon's month (once round the giant), s.
pub const MONTH: f64 = 3.0 * 3600.0;
/// Bodies in [`system`].
pub const STAR: usize = 0;
pub const GIANT: usize = 1;
pub const MOON: usize = 2;
pub const DARK_MOON: usize = 3;
/// How many bodies the sky has.
const BODIES: usize = 4;

/// The sky's index for a walkable body.
pub fn sky_index(body: BodyId) -> usize {
    MOON + body as usize
}
/// How far away the star is drawn; inside the camera's far plane.
const SKY_DISTANCE: f32 = 15_000.0;
/// Planets and moons are drawn nearer than the star (so they pass in
/// front of it), nearer ones nearer still, between these distances.
const NEAR_DRAW: f32 = 8_000.0;
const FAR_DRAW: f32 = 13_000.0;
/// Collectors drawn when the whole core has been launched.
const COLLECTORS: usize = 900;
/// Orbits the collectors are spread over, each tilted differently.
const RINGS: usize = 9;

/// The solar system, scaled to toy planets: a star 330 km across, a gas
/// giant 24 km across 5,000 km out, and our 2 km moon 80 km from the giant.
/// Gravity and orbits are real at that scale, so a year takes hours.
pub fn system() -> &'static System {
    static SYSTEM: LazyLock<System> = LazyLock::new(build_system);
    &SYSTEM
}

fn build_system() -> System {
    // The star's mass sets the year for a 5,000 km orbit.
    let year_radius: f64 = 5.0e6;
    let star_mu = year_radius.powi(3) * (TAU / YEAR).powi(2);
    let giant_orbit = Orbit {
        e: 0.04,
        ..Orbit::with_period(star_mu, YEAR)
    };
    let month_radius: f64 = 80_000.0;
    let giant_mu = month_radius.powi(3) * (TAU / MONTH).powi(2);
    let moon_orbit = Orbit {
        e: 0.02,
        // Tilted a little, so eclipses vary from grazing to total.
        i: 0.08,
        node: 0.6,
        // Starts on the star's side of the giant: the first eclipse is
        // half a month in.
        m0: PI,
        ..Orbit::with_period(giant_mu, MONTH)
    };
    // The dark moon: further out, so slower (Kepler's third law), with
    // its own spin.
    let dark_orbit = Orbit {
        a: 140_000.0,
        e: 0.03,
        i: 0.05,
        node: 2.0,
        periapsis: 0.7,
        m0: 0.0,
        mu: giant_mu,
    };
    let mut sys = System {
        bodies: vec![
            Body {
                name: "the star",
                radius: 1.65e5,
                mu: star_mu,
                orbit: None,
                spin: Spin::tilted(30.0 * 3600.0, 0.1, 0.0),
            },
            Body {
                name: "the giant",
                radius: 12_000.0,
                mu: giant_mu,
                orbit: Some((STAR, giant_orbit)),
                spin: Spin::tilted(50.0 * 60.0, 0.05, 1.0),
            },
            Body {
                name: "the starter moon",
                radius: 1_000.0,
                mu: orbit::G * 1.3e13,
                orbit: Some((GIANT, moon_orbit)),
                // The pole leans toward where the star is at time zero:
                // midsummer in the north.
                spin: Spin::tilted(MOON_SPIN, MOON_TILT, PI),
            },
            Body {
                name: "the dark moon",
                radius: 700.0,
                mu: orbit::G * 4.0e12,
                orbit: Some((GIANT, dark_orbit)),
                spin: Spin::tilted(17.0 * 60.0, 0.14, 2.5),
            },
        ],
    };
    // Turn the moon so the sun starts at SUN_DIR's bearing.
    let frame0 = sys.bodies[MOON].spin.orientation(0.0);
    let v = frame0.inverse() * (sys.position(STAR, 0.0) - sys.position(MOON, 0.0));
    let target = SUN_DIR.as_dvec3();
    let bearing = |d: DVec3| (-d.z).atan2(d.x);
    sys.bodies[MOON].spin.phase = bearing(v) - bearing(target);
    sys
}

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

/// The star's disc and halo; `scale` is its size relative to the disc.
#[derive(Component)]
struct StarDisc {
    scale: f32,
}

/// A planet or moon in the sky: its index in [`system`].
#[derive(Component)]
struct Disc(usize);

/// One collector: its ring and its place along it.
#[derive(Component)]
struct Collector {
    index: usize,
    ring: usize,
    phase: f32,
}

/// Direction to the sun at time `t`, in the starter moon's frame.
pub fn sun_dir_at(t: f64) -> Vec3 {
    system().seen_from(MOON, STAR, t).normalize().as_vec3()
}

/// Another body in the sky: which, its direction (inertial frame), its
/// angular radius and how far off it is, m.
#[derive(Clone, Copy, Debug, Default)]
struct InSky {
    index: usize,
    dir: Vec3,
    radius: f32,
    distance: f64,
}

/// The world clock (seconds of game time) and the sky it gives on one body.
#[derive(Resource, Clone, Copy)]
pub struct Sun {
    pub t: f64,
    /// The body this is the sky of.
    pub body: BodyId,
    /// Direction to the sun, in the body's frame.
    pub dir: Vec3,
    /// How much of the sun's disc is showing: below 1 in an eclipse.
    pub light: f32,
    /// Direction to the star in the inertial frame, and its angular radius.
    star: Vec3,
    star_radius: f32,
    /// The planets and moons other than this one.
    others: [InSky; BODIES - 2],
    /// Turns the inertial frame into the body's.
    to_body: Quat,
}

impl Sun {
    /// `MEGA_CLOCK=seconds` starts at another time, for testing.
    pub fn starting() -> Self {
        let t = std::env::var("MEGA_CLOCK")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        Self::at(t, crate::terrain::STARTER)
    }

    /// The sky on `body` at time `t`.
    pub fn at(t: f64, body: BodyId) -> Self {
        let sys = system();
        let me = sky_index(body);
        let here = sys.position(me, t);
        let to_star = sys.position(STAR, t) - here;
        let star_radius = (sys.bodies[STAR].radius / to_star.length()).asin();
        let mut others = [InSky::default(); BODIES - 2];
        let mut light = 1.0f64;
        let mut k = 0;
        for index in 0..BODIES {
            if index == STAR || index == me {
                continue;
            }
            let d = sys.position(index, t) - here;
            let radius = (sys.bodies[index].radius / d.length()).asin();
            let covered = orbit::visible_fraction(star_radius, radius, to_star.angle_between(d));
            light = light.min(covered);
            others[k] = InSky {
                index,
                dir: d.normalize().as_vec3(),
                radius: radius as f32,
                distance: d.length(),
            };
            k += 1;
        }
        let to_body = sys.bodies[me].spin.orientation(t).inverse();
        Self {
            t,
            body,
            dir: (to_body * to_star.normalize()).as_vec3(),
            light: light as f32,
            star: to_star.normalize().as_vec3(),
            star_radius: star_radius as f32,
            others,
            to_body: to_body.as_quat(),
        }
    }

    /// What is eclipsing the sun, if anything.
    pub fn eclipser(&self) -> Option<&'static str> {
        if self.light >= 1.0 {
            return None;
        }
        self.others
            .iter()
            .filter(|o| o.dir.angle_between(self.star) < o.radius + self.star_radius)
            .min_by(|a, b| a.distance.total_cmp(&b.distance))
            .map(|o| system().bodies[o.index].name)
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

/// The season at time `t` where "up" is `up`: the year starts at
/// midsummer in the north, and the south has the opposite season.
pub fn season(t: f64, up: Vec3) -> &'static str {
    let o = system().bodies[GIANT].orbit.expect("the giant orbits").1;
    // (Both moons go round the star with the giant, so share its year.)
    let mut f = (t / o.period()).rem_euclid(1.0);
    if up.y < 0.0 {
        f = (f + 0.5).rem_euclid(1.0);
    }
    ["summer", "autumn", "winter", "spring"][((f + 0.125) * 4.0) as usize % 4]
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
    planet: Option<Res<PlanetRes>>,
    mut sun: ResMut<Sun>,
    mut clock: Query<&mut WorldClock>,
) {
    let mut t = sun.t + time.delta_secs_f64();
    if let Ok(mut c) = clock.single_mut() {
        if matches!(*role, crate::net::Role::Client) {
            if c.is_changed() {
                t = c.t;
            }
        } else if (t - c.t).abs() >= 1.0 {
            c.t = t;
        }
    }
    *sun = Sun::at(t, planet.map_or(sun.body, |p| p.here));
}

/// Daylight on the moon at full sun.
const DAYLIGHT: f32 = bevy::light::light_consts::lux::FULL_DAYLIGHT * 0.8;

fn move_sunlight(sun: Res<Sun>, mut light: Query<(&mut Transform, &mut DirectionalLight)>) {
    for (mut tf, mut l) in &mut light {
        *tf = Transform::default().looking_to(-sun.dir, Vec3::Y);
        l.illuminance = DAYLIGHT * sun.light;
    }
}

fn spawn_sky(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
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
    let giant = materials.add(StandardMaterial {
        base_color_texture: Some(images.add(giant_bands())),
        perceptual_roughness: 1.0,
        reflectance: 0.1,
        ..default()
    });
    let ball = meshes.add(Sphere::new(1.0).mesh().uv(48, 24));
    let fine_ball = meshes.add(Sphere::new(1.0).mesh().uv(96, 64));
    let mut rock = |grey: f32| {
        materials.add(StandardMaterial {
            base_color: Color::srgb(grey, grey * 0.97, grey * 0.93),
            perceptual_roughness: 1.0,
            reflectance: 0.05,
            ..default()
        })
    };
    let chip = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    commands
        .spawn((Sky, Transform::default(), Visibility::default()))
        .with_children(|c| {
            c.spawn((
                StarDisc { scale: 1.0 },
                Mesh3d(ball.clone()),
                MeshMaterial3d(sun),
                NotShadowCaster,
            ));
            c.spawn((
                StarDisc { scale: 1.6 },
                Mesh3d(ball),
                MeshMaterial3d(halo),
                NotShadowCaster,
            ));
            c.spawn((
                Disc(GIANT),
                Mesh3d(fine_ball.clone()),
                MeshMaterial3d(giant),
                NotShadowCaster,
            ));
            for (index, grey) in [(MOON, 0.62), (DARK_MOON, 0.26)] {
                c.spawn((
                    Disc(index),
                    Mesh3d(fine_ball.clone()),
                    MeshMaterial3d(rock(grey)),
                    NotShadowCaster,
                ));
            }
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
                    Transform::from_scale(Vec3::splat(40.0)),
                    Visibility::Hidden,
                ));
            }
        });
}

/// Cloud bands for the giant: a strip of colour from pole to pole.
fn giant_bands() -> Image {
    use bevy::asset::RenderAssetUsages;
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
    const ROWS: u32 = 128;
    let mut data = Vec::with_capacity(ROWS as usize * 4);
    for row in 0..ROWS {
        let lat = (row as f32 + 0.5) / ROWS as f32 * std::f32::consts::PI;
        let band =
            (lat * 9.0).sin() * 0.6 + (lat * 23.0 + 1.0).sin() * 0.25 + (lat * 41.0).sin() * 0.15;
        let k = 0.5 + 0.5 * band;
        let pale = Vec3::new(0.93, 0.86, 0.72);
        let rust = Vec3::new(0.72, 0.48, 0.32);
        let mut c = pale.lerp(rust, k);
        // Bluish-grey poles.
        let polar = (lat - std::f32::consts::FRAC_PI_2).abs() / std::f32::consts::FRAC_PI_2;
        c = c.lerp(Vec3::new(0.55, 0.62, 0.7), polar.powi(4));
        data.extend(c.to_array().map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8));
        data.push(255);
    }
    Image::new(
        Extent3d {
            width: 1,
            height: ROWS,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// Keeps the sky round the camera, turned to match the moon's spin, with
/// the star and the giant where they are now. Sky children are placed in
/// the inertial frame; the sky's own rotation turns that into the moon's.
#[allow(clippy::type_complexity)]
fn follow_camera(
    sun: Res<Sun>,
    planets: Option<Res<PlanetRes>>,
    players: Query<&Transform, (With<Player>, Without<Sky>)>,
    mut sky: Query<&mut Transform, (With<Sky>, Without<StarDisc>, Without<Disc>)>,
    mut star: Query<(&StarDisc, &mut Transform), (Without<Sky>, Without<Disc>, Without<Player>)>,
    mut discs: Query<
        (&Disc, &mut Transform, &mut Visibility),
        (With<Disc>, Without<Sky>, Without<StarDisc>, Without<Player>),
    >,
) {
    let (Ok(cam), Ok(mut sky)) = (players.single(), sky.single_mut()) else {
        return;
    };
    sky.translation = cam.translation;
    sky.rotation = sun.to_body;
    for (disc, mut tf) in &mut star {
        tf.translation = sun.star * SKY_DISTANCE;
        tf.scale = Vec3::splat(SKY_DISTANCE * sun.star_radius.tan() * disc.scale);
    }
    for (disc, mut tf, mut vis) in &mut discs {
        let Some(o) = sun.others.iter().find(|o| o.index == disc.0) else {
            // The body we're standing on.
            vis.set_if_neq(Visibility::Hidden);
            continue;
        };
        vis.set_if_neq(Visibility::Inherited);
        // Nearer bodies are drawn nearer, so they pass in front.
        let f = ((o.distance / 30_000.0).ln() / (10_000_000.0f64 / 30_000.0).ln()).clamp(0.0, 1.0);
        let draw = NEAR_DRAW + (FAR_DRAW - NEAR_DRAW) * f as f32;
        tf.translation = o.dir * draw;
        // A moon being taken apart looks smaller.
        let shrunk = o
            .index
            .checked_sub(MOON)
            .and_then(|b| planets.as_ref()?.bodies.get(b))
            .map_or(1.0, |p| p.scale());
        tf.scale = Vec3::splat(draw * o.radius.tan() * shrunk);
        tf.rotation = system().bodies[o.index].spin.orientation(sun.t).as_quat();
    }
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
    sky: Res<Sun>,
    mut collectors: Query<(&Collector, &mut Transform, &mut Visibility)>,
) {
    let launched = progress.single().map_or(0.0, |p| p.launched);
    let shown = (swarm_fraction(
        launched,
        planet.body(crate::terrain::STARTER).initial_mass(),
    ) * COLLECTORS as f32)
        .ceil() as usize;
    let sun = sky.star;
    let sun_radius = SKY_DISTANCE * sky.star_radius.tan();
    // A fixed frame round the star, so the rings don't spin as it moves.
    let u = sun.cross(Vec3::Y).normalize_or(Vec3::X);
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
        let radius = sun_radius * (2.2 + 0.5 * (c.ring % 3) as f32);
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
    fn a_new_game_starts_with_the_sun_at_sun_dir() {
        let a = sun_dir_at(0.0);
        assert!(a.distance(SUN_DIR.normalize()) < 0.02, "{a}");
        assert_eq!(Sun::at(0.0, 0).light, 1.0);
    }

    #[test]
    fn the_sun_goes_round_once_a_solar_day() {
        let day = system().solar_day(MOON);
        // Longer than the spin: the moon is going round the star too.
        assert!(day > MOON_SPIN && day < MOON_SPIN * 1.1, "{day}");
        let a = sun_dir_at(0.0);
        let b = sun_dir_at(day / 2.0);
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z).normalize();
        assert!(flat(a).dot(flat(b)) < -0.99);
        // Back where it was, give or take a few degrees: the solar day is
        // an average, and the giant's elliptical orbit and the moon's own
        // orbit round the giant make real days run a little long or short.
        assert!(sun_dir_at(day).distance(a) < 0.08);
        // Noon where the sun is overhead, midnight opposite.
        let sun = Sun::at(0.0, 0);
        let flat = flat(a);
        assert!((sun.local_hour(flat) - 12.0).abs() < 0.01);
        let midnight = sun.local_hour(-flat);
        assert!(midnight.min(24.0 - midnight) < 0.01);
    }

    #[test]
    fn seasons_follow_the_year() {
        // Midsummer in the north at the start, midwinter half a year on.
        let summer = sun_dir_at(0.0).y.asin();
        let winter = sun_dir_at(YEAR / 2.0).y.asin();
        assert!((summer - MOON_TILT as f32).abs() < 0.03, "{summer}");
        assert!((winter + MOON_TILT as f32).abs() < 0.03, "{winter}");
        assert!(sun_dir_at(YEAR / 4.0).y.abs() < 0.05);
    }

    #[test]
    fn the_giant_eclipses_the_sun_each_month() {
        let mut darkest = 1.0f32;
        let mut dark = 0.0;
        let mut t = 0.0;
        while t < MONTH {
            let l = Sun::at(t, 0).light;
            darkest = darkest.min(l);
            dark += (1.0 - l) as f64 * 10.0;
            t += 10.0;
        }
        assert!(darkest < 0.5, "{darkest}");
        // A few minutes of a three-hour month.
        assert!(dark > 60.0 && dark < 1200.0, "{dark}");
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
