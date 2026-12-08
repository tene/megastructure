//! Cube-sphere geometry.
//!
//! The sphere is split into six faces of a cube. Each face has an
//! `n` by `n` grid of quads, i.e. `(n + 1)^2` samples indexed `0..=n` on each
//! axis. We use the *equi-angular* mapping: grid coordinate `a` in `[-1, 1]`
//! maps to `tan(a * PI / 4)` on the cube face, which spreads samples far more
//! evenly over the sphere than a plain cube projection.
//!
//! Samples on face edges exist on both neighbouring faces. Every per-sample
//! quantity here is computed from the sample's world direction, so the copies
//! agree, and [`sample_solid_angle`] gives each copy only the part of the cell
//! that lies on its own face, so nothing is counted twice.

use glam::{DVec3, Vec3};
use std::f64::consts::FRAC_PI_4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Face {
    PosX,
    NegX,
    PosY,
    NegY,
    PosZ,
    NegZ,
}

impl Face {
    pub const ALL: [Face; 6] = [
        Face::PosX,
        Face::NegX,
        Face::PosY,
        Face::NegY,
        Face::PosZ,
        Face::NegZ,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    /// `(normal, u, v)` with `u x v = normal`, so triangles wound
    /// `(i, j) -> (i + 1, j) -> (i + 1, j + 1)` face outwards.
    pub fn axes(self) -> (Vec3, Vec3, Vec3) {
        match self {
            Face::PosX => (Vec3::X, Vec3::NEG_Z, Vec3::Y),
            Face::NegX => (Vec3::NEG_X, Vec3::Z, Vec3::Y),
            Face::PosY => (Vec3::Y, Vec3::X, Vec3::NEG_Z),
            Face::NegY => (Vec3::NEG_Y, Vec3::X, Vec3::Z),
            Face::PosZ => (Vec3::Z, Vec3::X, Vec3::Y),
            Face::NegZ => (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
        }
    }

    fn axes_f64(self) -> (DVec3, DVec3, DVec3) {
        let (n, u, v) = self.axes();
        (n.as_dvec3(), u.as_dvec3(), v.as_dvec3())
    }
}

/// Grid coordinate (`0..=n`, may be fractional or slightly outside) to
/// face parameter `a` in `[-1, 1]`.
#[inline]
pub fn grid_to_param(i: f64, n: u32) -> f64 {
    2.0 * i / n as f64 - 1.0
}

/// Face parameter in `[-1, 1]` to grid coordinate.
#[inline]
pub fn param_to_grid(a: f64, n: u32) -> f64 {
    (a + 1.0) * 0.5 * n as f64
}

/// Unit direction for face parameters `(a, b)`. Parameters a little outside
/// `[-1, 1]` are fine: they continue smoothly onto the neighbouring face.
pub fn param_dir(face: Face, a: f64, b: f64) -> DVec3 {
    let (n, u, v) = face.axes_f64();
    let x = (a * FRAC_PI_4).tan();
    let y = (b * FRAC_PI_4).tan();
    (n + u * x + v * y).normalize()
}

/// Unit direction of grid sample `(i, j)` on `face` for an `n` grid.
pub fn sample_dir(face: Face, i: f64, j: f64, n: u32) -> DVec3 {
    param_dir(face, grid_to_param(i, n), grid_to_param(j, n))
}

/// The face a direction falls on, with its face parameters `(a, b)`.
pub fn dir_to_face_param(dir: DVec3) -> (Face, f64, f64) {
    let ax = dir.abs();
    let face = if ax.x >= ax.y && ax.x >= ax.z {
        if dir.x >= 0.0 { Face::PosX } else { Face::NegX }
    } else if ax.y >= ax.z {
        if dir.y >= 0.0 { Face::PosY } else { Face::NegY }
    } else if dir.z >= 0.0 {
        Face::PosZ
    } else {
        Face::NegZ
    };
    let (a, b) = project_to_face(face, dir).expect("direction is in front of its own face");
    (face, a, b)
}

/// Face parameters of `dir` projected onto `face`'s plane, if `dir` points
/// towards that face's side of the cube at all. Result may lie outside `[-1, 1]`.
pub fn project_to_face(face: Face, dir: DVec3) -> Option<(f64, f64)> {
    let (n, u, v) = face.axes_f64();
    let dn = dir.dot(n);
    if dn <= 1e-9 {
        return None;
    }
    let x = dir.dot(u) / dn;
    let y = dir.dot(v) / dn;
    Some((x.atan() / FRAC_PI_4, y.atan() / FRAC_PI_4))
}

/// Solid angle of the rectangle `[x0, x1] x [y0, y1]` on the plane at unit
/// distance (exact).
fn plane_rect_solid_angle(x0: f64, x1: f64, y0: f64, y1: f64) -> f64 {
    let f = |x: f64, y: f64| (x * y).atan2((1.0 + x * x + y * y).sqrt());
    f(x1, y1) - f(x0, y1) - f(x1, y0) + f(x0, y0)
}

/// Solid angle (steradians) owned by grid sample `(i, j)`: the cell
/// `[i - 0.5, i + 0.5] x [j - 0.5, j + 0.5]` clipped to this face. Summed over
/// all samples of all six faces this is exactly `4 * PI`.
pub fn sample_solid_angle(i: u32, j: u32, n: u32) -> f64 {
    let clip = |c: f64| c.clamp(0.0, n as f64);
    let to_plane = |g: f64| (grid_to_param(g, n) * FRAC_PI_4).tan();
    let x0 = to_plane(clip(i as f64 - 0.5));
    let x1 = to_plane(clip(i as f64 + 0.5));
    let y0 = to_plane(clip(j as f64 - 0.5));
    let y1 = to_plane(clip(j as f64 + 0.5));
    plane_rect_solid_angle(x0, x1, y0, y1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn axes_are_right_handed() {
        for f in Face::ALL {
            let (n, u, v) = f.axes();
            assert!((u.cross(v) - n).length() < 1e-6, "{f:?}");
        }
    }

    #[test]
    fn round_trip_dir() {
        for f in Face::ALL {
            for &(a, b) in &[(0.0, 0.0), (0.5, -0.25), (-0.99, 0.99), (0.3, 0.7)] {
                let d = param_dir(f, a, b);
                let (f2, a2, b2) = dir_to_face_param(d);
                assert_eq!(f, f2);
                assert!((a - a2).abs() < 1e-9 && (b - b2).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn edge_samples_agree_across_faces() {
        // The +X face's a = 1 edge is the +Z face's a = -1... in some
        // orientation. Checking via directions: every edge sample direction of
        // one face must be an edge sample direction of another face.
        let n = 8;
        let d = sample_dir(Face::PosZ, n as f64, 3.0, n);
        let (a, b) = project_to_face(Face::PosX, d).unwrap();
        assert!((a.abs() - 1.0).abs() < 1e-9 || (b.abs() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn solid_angles_sum_to_sphere() {
        let n = 16;
        let mut total = 0.0;
        for _ in Face::ALL {
            for j in 0..=n {
                for i in 0..=n {
                    total += sample_solid_angle(i, j, n);
                }
            }
        }
        assert!((total - 4.0 * PI).abs() < 1e-9, "total = {total}");
    }
}
