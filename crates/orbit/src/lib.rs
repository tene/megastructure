//! Orbits and spin: where every body in the solar system is, and which way
//! it faces, at any time.
//!
//! Each body follows a fixed Kepler ellipse around its parent (no n-body
//! perturbations: stable, cheap, and the same on every machine). A body's
//! spin is its own property: a sidereal rotation period and an axis fixed
//! in space. So the length of a day isn't set anywhere; it falls out of
//! the spin and the orbit together, as it does for real planets.
//!
//! Frames: the inertial frame has the star at the origin and the ecliptic
//! (the plane most orbits lie near) in XZ, with +Y as ecliptic north. A
//! body's own frame has its spin axis as +Y.
//!
//! Units are SI: metres, seconds, kilograms. The bodies are toys (a moon a
//! kilometre across), so the system is scaled to match: a year is hours,
//! not months, but the maths is real.

use glam::{DQuat, DVec3};
use std::f64::consts::TAU;

/// Newton's gravitational constant, m^3 kg^-1 s^-2.
pub const G: f64 = 6.674_30e-11;

/// A Kepler orbit around a parent body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orbit {
    /// The parent's gravitational parameter (G times its mass), m^3/s^2.
    pub mu: f64,
    /// Semi-major axis, m.
    pub a: f64,
    /// Eccentricity, 0 (circle) to just under 1.
    pub e: f64,
    /// Inclination to the ecliptic, radians.
    pub i: f64,
    /// Longitude of the ascending node, radians.
    pub node: f64,
    /// Argument of periapsis, radians.
    pub periapsis: f64,
    /// Mean anomaly at time zero, radians.
    pub m0: f64,
}

impl Orbit {
    /// An orbit with the given period around a parent with gravitational
    /// parameter `mu` (Kepler's third law gives the size).
    pub fn with_period(mu: f64, period: f64) -> Self {
        let a = (mu * (period / TAU).powi(2)).cbrt();
        Orbit {
            mu,
            a,
            e: 0.0,
            i: 0.0,
            node: 0.0,
            periapsis: 0.0,
            m0: 0.0,
        }
    }

    /// Time for one orbit, s.
    pub fn period(&self) -> f64 {
        TAU * (self.a.powi(3) / self.mu).sqrt()
    }

    /// Mean motion, radians per second.
    pub fn mean_motion(&self) -> f64 {
        (self.mu / self.a.powi(3)).sqrt()
    }

    /// Solves Kepler's equation `M = E - e sin E` for the eccentric anomaly.
    pub fn eccentric_anomaly(&self, mean: f64) -> f64 {
        let m = mean.rem_euclid(TAU);
        let mut e_anom = if self.e < 0.8 {
            m
        } else {
            std::f64::consts::PI
        };
        for _ in 0..30 {
            let f = e_anom - self.e * e_anom.sin() - m;
            let step = f / (1.0 - self.e * e_anom.cos());
            e_anom -= step;
            if step.abs() < 1e-13 {
                break;
            }
        }
        e_anom
    }

    /// Rotates the orbit's own plane (periapsis along +X, motion toward
    /// -Z, so orbits run anticlockwise seen from ecliptic north) into the
    /// inertial frame.
    fn orientation(&self) -> DQuat {
        DQuat::from_rotation_y(self.node)
            * DQuat::from_rotation_x(self.i)
            * DQuat::from_rotation_y(self.periapsis)
    }

    /// Position relative to the parent at time `t`, m.
    pub fn position(&self, t: f64) -> DVec3 {
        let e_anom = self.eccentric_anomaly(self.m0 + self.mean_motion() * t);
        let b = self.a * (1.0 - self.e * self.e).sqrt();
        let local = DVec3::new(self.a * (e_anom.cos() - self.e), 0.0, -b * e_anom.sin());
        self.orientation() * local
    }

    /// Velocity relative to the parent at time `t`, m/s.
    pub fn velocity(&self, t: f64) -> DVec3 {
        let e_anom = self.eccentric_anomaly(self.m0 + self.mean_motion() * t);
        let b = self.a * (1.0 - self.e * self.e).sqrt();
        let rate = self.mean_motion() / (1.0 - self.e * e_anom.cos());
        let local = DVec3::new(-self.a * e_anom.sin(), 0.0, -b * e_anom.cos()) * rate;
        self.orientation() * local
    }

    /// The orbit's north pole (the direction its angular momentum points).
    pub fn normal(&self) -> DVec3 {
        self.orientation() * DVec3::Y
    }
}

/// How a body turns: about an axis fixed in space, at a steady rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spin {
    /// Sidereal rotation period (one turn against the stars), s. Negative
    /// spins backwards (retrograde).
    pub period: f64,
    /// The body's north pole in the inertial frame.
    pub axis: DVec3,
    /// How far round it has turned at time zero, radians.
    pub phase: f64,
}

impl Spin {
    /// Tilts the pole `tilt` radians from ecliptic north, leaning toward
    /// the direction `toward` (measured round the ecliptic from +X).
    pub fn tilted(period: f64, tilt: f64, toward: f64) -> Self {
        let axis = DQuat::from_rotation_y(toward) * DQuat::from_rotation_z(-tilt) * DVec3::Y;
        Spin {
            period,
            axis,
            phase: 0.0,
        }
    }

    /// The body's orientation at time `t`: turns body-frame vectors into
    /// the inertial frame.
    pub fn orientation(&self, t: f64) -> DQuat {
        let tilt = DQuat::from_rotation_arc(DVec3::Y, self.axis.normalize());
        let angle = self.phase + TAU * t / self.period;
        tilt * DQuat::from_rotation_y(angle.rem_euclid(TAU))
    }
}

/// One body: a star, planet or moon.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub name: &'static str,
    /// Mean radius, m.
    pub radius: f64,
    /// Gravitational parameter (G times the mass), m^3/s^2.
    pub mu: f64,
    /// What it orbits (an index into the system's bodies) and how.
    /// `None` for the star.
    pub orbit: Option<(usize, Orbit)>,
    pub spin: Spin,
}

/// A star and everything orbiting it. Parents come before their children.
#[derive(Clone, Debug, PartialEq)]
pub struct System {
    pub bodies: Vec<Body>,
}

impl System {
    /// A body's position in the inertial frame (relative to the star), m.
    pub fn position(&self, body: usize, t: f64) -> DVec3 {
        let mut pos = DVec3::ZERO;
        let mut b = body;
        while let Some((parent, orbit)) = self.bodies[b].orbit {
            pos += orbit.position(t);
            b = parent;
        }
        pos
    }

    /// Where `other` is as seen from `from`'s centre, in `from`'s own
    /// (spinning) frame, m.
    pub fn seen_from(&self, from: usize, other: usize, t: f64) -> DVec3 {
        let d = self.position(other, t) - self.position(from, t);
        self.bodies[from].spin.orientation(t).inverse() * d
    }

    /// The average time from noon to noon on `body`: its spin against the
    /// star, which turns more slowly (or faster) because the body moves
    /// round the star as it spins.
    pub fn solar_day(&self, body: usize) -> f64 {
        // The orbit that carries the body round the star: its own if it
        // orbits the star, else its planet's.
        let mut b = body;
        let mut year = None;
        while let Some((parent, orbit)) = self.bodies[b].orbit {
            if self.bodies[parent].orbit.is_none() {
                year = Some(orbit);
            }
            b = parent;
        }
        let spin = self.bodies[body].spin;
        match year {
            Some(o) => {
                // Prograde spin and orbit subtract, by how well they align.
                let along = spin.axis.normalize().dot(o.normal());
                1.0 / (1.0 / spin.period - along / o.period())
            }
            None => spin.period,
        }
    }
}

/// How much of a light source of angular radius `source` is visible when a
/// disc of angular radius `blocker` sits `apart` radians from it: 1 when
/// clear, 0 in total eclipse. All angles in radians.
pub fn visible_fraction(source: f64, blocker: f64, apart: f64) -> f64 {
    let (r, s, d) = (source, blocker, apart);
    if d >= r + s {
        return 1.0;
    }
    if d <= s - r {
        return 0.0; // the blocker covers the whole source
    }
    let area = std::f64::consts::PI * r * r;
    if d <= r - s {
        return 1.0 - (s * s) / (r * r); // an annulus of light remains
    }
    // Two overlapping circles (small angles, so flat geometry is close).
    let a1 = ((d * d + r * r - s * s) / (2.0 * d * r))
        .clamp(-1.0, 1.0)
        .acos();
    let a2 = ((d * d + s * s - r * r) / (2.0 * d * s))
        .clamp(-1.0, 1.0)
        .acos();
    let overlap = r * r * a1 + s * s * a2
        - 0.5
            * ((-d + r + s) * (d + r - s) * (d - r + s) * (d + r + s))
                .max(0.0)
                .sqrt();
    (1.0 - overlap / area).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MU: f64 = 4.0e14;

    #[test]
    fn kepler_third_law() {
        let o = Orbit::with_period(MU, 3600.0);
        assert!((o.period() - 3600.0).abs() < 1e-6);
    }

    #[test]
    fn circular_orbits_stay_at_one_radius_and_return() {
        let o = Orbit {
            i: 0.3,
            node: 1.0,
            ..Orbit::with_period(MU, 1000.0)
        };
        for k in 0..20 {
            let p = o.position(k as f64 * 37.0);
            assert!((p.length() - o.a).abs() < 1e-6 * o.a);
        }
        assert!(o.position(0.0).distance(o.position(1000.0)) < 1e-6 * o.a);
    }

    #[test]
    fn ellipses_conserve_energy_and_angular_momentum() {
        let o = Orbit {
            e: 0.6,
            i: 0.2,
            node: 0.5,
            periapsis: 1.2,
            m0: 0.3,
            ..Orbit::with_period(MU, 5000.0)
        };
        let energy = |t: f64| o.velocity(t).length_squared() / 2.0 - MU / o.position(t).length();
        let h = |t: f64| o.position(t).cross(o.velocity(t));
        let (e0, h0) = (energy(0.0), h(0.0));
        assert!((e0 + MU / (2.0 * o.a)).abs() < 1e-9 * e0.abs());
        for k in 1..50 {
            let t = k as f64 * 97.0;
            assert!((energy(t) - e0).abs() < 1e-9 * e0.abs());
            assert!(h(t).distance(h0) < 1e-9 * h0.length());
        }
        // Angular momentum points along the orbit's normal.
        assert!(h0.normalize().distance(o.normal()) < 1e-9);
        // Velocity is the derivative of position.
        let t = 1234.0;
        let numeric = (o.position(t + 0.01) - o.position(t - 0.01)) / 0.02;
        assert!(numeric.distance(o.velocity(t)) < 1e-4 * o.velocity(t).length());
    }

    #[test]
    fn unprojected_orbits_run_anticlockwise_from_the_north() {
        let o = Orbit::with_period(MU, 1000.0);
        assert!(o.normal().distance(DVec3::Y) < 1e-12);
    }

    #[test]
    fn spin_turns_about_its_axis() {
        let s = Spin::tilted(600.0, 0.4, 1.0);
        assert!((s.axis.angle_between(DVec3::Y) - 0.4).abs() < 1e-12);
        assert!((s.orientation(123.0) * DVec3::Y).distance(s.axis) < 1e-12);
        let a = s.orientation(0.0) * DVec3::X;
        let b = s.orientation(150.0) * DVec3::X;
        assert!((a.angle_between(b) - TAU / 4.0).abs() < 1e-9);
        assert!((s.orientation(600.0) * DVec3::X).distance(a) < 1e-9);
    }

    fn system(spin: f64, year: f64) -> System {
        let star_mu = 1e13;
        System {
            bodies: vec![
                Body {
                    name: "star",
                    radius: 1e5,
                    mu: star_mu,
                    orbit: None,
                    spin: Spin::tilted(1e5, 0.0, 0.0),
                },
                Body {
                    name: "planet",
                    radius: 100.0,
                    mu: 1.0,
                    orbit: Some((0, Orbit::with_period(star_mu, year))),
                    spin: Spin::tilted(spin, 0.0, 0.0),
                },
            ],
        }
    }

    /// Noon to noon: watch the star cross a fixed meridian and time it.
    #[test]
    fn day_length_comes_from_spin_and_orbit() {
        let (spin, year) = (1000.0, 20_000.0);
        let sys = system(spin, year);
        let predicted = sys.solar_day(1);
        assert!(predicted > spin);
        // Times when the star is due +X in the planet's frame.
        let azimuth = |t: f64| {
            let d = sys.seen_from(1, 0, t);
            d.z.atan2(d.x)
        };
        let mut crossings = Vec::new();
        let mut t = 0.0;
        while crossings.len() < 3 {
            let (a, b) = (azimuth(t), azimuth(t + 1.0));
            if a < 0.0 && b >= 0.0 && (b - a) < 1.0 {
                crossings.push(t - a / (b - a));
            }
            t += 1.0;
        }
        let measured = crossings[2] - crossings[1];
        assert!(
            (measured - predicted).abs() < 0.5,
            "{measured} vs {predicted}"
        );
        // A planet spinning at the same rate as it orbits keeps one face
        // to the star.
        let locked = system(year, year);
        assert!(locked.solar_day(1).is_infinite() || locked.solar_day(1) > 1e12);
    }

    #[test]
    fn eclipses() {
        assert_eq!(visible_fraction(0.01, 0.05, 0.2), 1.0);
        assert_eq!(visible_fraction(0.01, 0.05, 0.0), 0.0);
        assert!((visible_fraction(0.02, 0.01, 0.0) - 0.75).abs() < 1e-12);
        // Half the source covered by a huge blocker's straight edge.
        let half = visible_fraction(0.01, 10.0, 10.0);
        assert!((half - 0.5).abs() < 1e-3, "{half}");
        // Monotonic as the blocker approaches.
        let mut last = 1.0;
        for k in (0..=100).rev() {
            let f = visible_fraction(0.01, 0.03, k as f64 * 0.0005);
            assert!(f <= last + 1e-12);
            last = f;
        }
    }
}
