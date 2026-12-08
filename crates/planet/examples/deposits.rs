//! Lists a planet's ore deposits: `cargo run -p planet --example deposits [seed]`.

use planet::PlanetSpec;

fn main() {
    let seed = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1234);
    let spec = PlanetSpec::starter_moon(seed);
    let sun = glam::Vec3::new(0.8, 0.35, 0.5).normalize();
    println!("seed {seed}: {} deposits", spec.deposits.len());
    println!(
        "{:<10} {:>7} {:>7} {:>6} {:>6} {:>6}",
        "kind", "radius", "top", "grade", "lat", "sun"
    );
    // Prospecting coverage: from random surface points, how often does the
    // sensor pick something up, and how often is the ground stained?
    let planet = planet::Planet::new(spec.clone());
    let (mut sensed, mut stained, n) = (0, 0, 2000);
    for k in 0..n {
        let t = k as f32 * 2.399_963; // golden-angle spiral
        let y = 1.0 - 2.0 * (k as f32 + 0.5) / n as f32;
        let s = (1.0 - y * y).sqrt();
        let dir = glam::Vec3::new(s * t.cos(), y, s * t.sin());
        let ground = planet.height_at_dir(dir.as_dvec3());
        if planet.anomaly(dir * (ground + 1.7), 400.0).is_some() {
            sensed += 1;
        }
        let h = spec.surface_hints(dir.as_dvec3(), ground);
        if h.rust > 0.2 || h.frost > 0.2 {
            stained += 1;
        }
    }
    println!(
        "sensor picks something up from {:.0}% of the surface; {:.1}% of the surface is visibly stained",
        100.0 * sensed as f32 / n as f32,
        100.0 * stained as f32 / n as f32
    );
    for d in &spec.deposits {
        let up = d.centre.normalize();
        println!(
            "{:<10} {:>6.1}m {:>6.1}m {:>5.0}% {:>6.2} {:>6.2}",
            d.kind.name(),
            d.radius,
            d.top_depth,
            d.grade * 100.0,
            up.y,
            up.dot(sun)
        );
    }
}
