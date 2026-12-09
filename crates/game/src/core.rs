//! The molten core: a glowing sphere of melt inside the planet, hidden until
//! a pit reaches it, and a fiery light over every pit that is pumping it.
//! The planet tracks how much has been pumped; the melt shrinks to match.

use crate::factory::Placed;
use crate::net::GameState;
use crate::swarm::ColonyView;
use crate::terrain::PlanetRes;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;

/// The melt stands this far above the pit floor, so it covers it.
const MELT_ABOVE_FLOOR: f32 = 0.4;
/// Light hanging over a pit that reaches the melt, this far above it.
const LIGHT_HEIGHT: f32 = 40.0;

pub struct CorePlugin;

impl Plugin for CorePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(OnEnter(GameState::Playing), spawn_melt)
            .add_systems(
                Update,
                (update_melt, pit_lights).run_if(in_state(GameState::Playing)),
            );
    }
}

#[derive(Component)]
struct Melt;

#[derive(Resource)]
struct MeltMaterial(Handle<StandardMaterial>);

/// A light over the pit of the hub it names.
#[derive(Component)]
struct PitLight(Entity);

fn spawn_melt(
    mut commands: Commands,
    planet: Res<PlanetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let material = materials.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.45, 0.08),
        emissive: LinearRgba::rgb(6.0, 1.6, 0.2),
        perceptual_roughness: 0.9,
        ..default()
    });
    commands.insert_resource(MeltMaterial(material.clone()));
    let mesh = Sphere::new(1.0)
        .mesh()
        .ico(6)
        .unwrap_or_else(|_| Sphere::new(1.0).mesh().uv(128, 64));
    commands.spawn((
        Melt,
        Mesh3d(meshes.add(mesh)),
        MeshMaterial3d(material),
        NotShadowCaster,
        Transform::from_scale(Vec3::splat(melt_radius(&planet))),
    ));
}

fn melt_radius(planet: &PlanetRes) -> f32 {
    let r = planet.core_radius_now();
    if r > 0.0 { r + MELT_ABOVE_FLOOR } else { 0.0 }
}

/// Shrinks the melt as it's pumped, and makes it seethe.
fn update_melt(
    time: Res<Time>,
    planet: Res<PlanetRes>,
    mut melt: Query<(&mut Transform, &mut Visibility), With<Melt>>,
    material: Res<MeltMaterial>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let r = melt_radius(&planet);
    for (mut tf, mut vis) in &mut melt {
        if (tf.scale.x - r).abs() > 1e-3 {
            tf.scale = Vec3::splat(r.max(1e-3));
        }
        let want = if r > 0.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
    }
    let t = time.elapsed_secs();
    let glow = 1.0 + 0.15 * (t * 1.3).sin() + 0.08 * (t * 3.7).sin();
    if let Some(mut m) = materials.get_mut(&material.0) {
        m.emissive = LinearRgba::rgb(6.0 * glow, 1.6 * glow, 0.2 * glow);
    }
}

/// Keeps a fiery light over each pit that has reached the melt.
fn pit_lights(
    mut commands: Commands,
    planet: Res<PlanetRes>,
    hubs: Query<(Entity, &ColonyView, &crate::terrain::OnBody), With<Placed>>,
    mut lights: Query<(Entity, &PitLight, &mut Transform)>,
) {
    let r = planet.core_radius_now();
    for (e, light, mut tf) in &mut lights {
        match hubs.get(light.0) {
            Ok((_, v, b)) if v.at_core && r > 0.0 && b.0 == planet.here => {
                tf.translation = Vec3::from(v.centre) * (r + LIGHT_HEIGHT);
            }
            _ => commands.entity(e).despawn(),
        }
    }
    for (hub, v, b) in &hubs {
        if b.0 == planet.here && v.at_core && r > 0.0 && !lights.iter().any(|(_, l, _)| l.0 == hub)
        {
            commands.spawn((
                PitLight(hub),
                PointLight {
                    color: Color::srgb(1.0, 0.5, 0.15),
                    intensity: 3.0e9,
                    range: 900.0,
                    shadow_maps_enabled: false,
                    ..default()
                },
                Transform::from_translation(Vec3::from(v.centre) * (r + LIGHT_HEIGHT)),
            ));
        }
    }
}
