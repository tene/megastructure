//! Small, dependency-free, deterministic gradient noise.
//!
//! Determinism matters: in co-op, every client regenerates the same base
//! terrain from the world seed, so this must give bit-identical results for
//! the same inputs on every machine (it only uses basic float operations).

use glam::Vec3;

#[inline]
fn hash3(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    let mut h = seed
        ^ (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    h
}

#[inline]
fn grad(h: u32, x: f32, y: f32, z: f32) -> f32 {
    // The 12 cube-edge gradients (plus 4 repeats), as in improved Perlin noise.
    match h & 15 {
        0 => x + y,
        1 => -x + y,
        2 => x - y,
        3 => -x - y,
        4 => x + z,
        5 => -x + z,
        6 => x - z,
        7 => -x - z,
        8 => y + z,
        9 => -y + z,
        10 => y - z,
        11 => -y - z,
        12 => x + y,
        13 => -x + y,
        14 => -y + z,
        _ => -y - z,
    }
}

#[inline]
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 3D gradient noise, roughly in [-1, 1].
pub fn gradient3(p: Vec3, seed: u32) -> f32 {
    let fx = p.x.floor();
    let fy = p.y.floor();
    let fz = p.z.floor();
    let (ix, iy, iz) = (fx as i32, fy as i32, fz as i32);
    let (x, y, z) = (p.x - fx, p.y - fy, p.z - fz);
    let (u, v, w) = (fade(x), fade(y), fade(z));

    let g = |dx: i32, dy: i32, dz: i32| {
        grad(
            hash3(ix + dx, iy + dy, iz + dz, seed),
            x - dx as f32,
            y - dy as f32,
            z - dz as f32,
        )
    };

    let x00 = lerp(g(0, 0, 0), g(1, 0, 0), u);
    let x10 = lerp(g(0, 1, 0), g(1, 1, 0), u);
    let x01 = lerp(g(0, 0, 1), g(1, 0, 1), u);
    let x11 = lerp(g(0, 1, 1), g(1, 1, 1), u);
    let y0 = lerp(x00, x10, v);
    let y1 = lerp(x01, x11, v);
    lerp(y0, y1, w)
}

/// Fractal (fBm) noise: `octaves` layers of gradient noise, each at double the
/// frequency and half the amplitude. Normalised to roughly [-1, 1].
pub fn fbm(p: Vec3, seed: u32, octaves: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for o in 0..octaves {
        sum += amp * gradient3(p * freq, seed.wrapping_add(o.wrapping_mul(0x9e37_79b9)));
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm
}

/// Smooth step from 0 at `e0` to 1 at `e1`.
#[inline]
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_bounded() {
        let mut max: f32 = 0.0;
        for i in 0..2000 {
            let p = Vec3::new(
                i as f32 * 0.37,
                i as f32 * 0.11 - 50.0,
                (i % 17) as f32 * 1.3,
            );
            let a = fbm(p, 42, 5);
            assert_eq!(a, fbm(p, 42, 5));
            max = max.max(a.abs());
        }
        assert!(max <= 1.5, "noise out of expected range: {max}");
        assert!(max > 0.1, "noise suspiciously flat: {max}");
    }

    #[test]
    fn zero_at_lattice_points() {
        assert_eq!(gradient3(Vec3::new(3.0, -2.0, 7.0), 1), 0.0);
    }
}
