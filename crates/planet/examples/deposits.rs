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
