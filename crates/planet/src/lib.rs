//! Planet terrain and geology kernel.
//!
//! Plain Rust with no Bevy types, so it can be unit-tested and benchmarked on
//! its own and is untouched by engine upgrades. See `docs/architecture.md`.
//!
//! - [`cube`]: cube-sphere grid maths.
//! - [`geology`]: layers, materials, ores and the planet's generating spec.
//! - [`deposits`]: ore bodies placed from the seed, and their surface hints.
//! - [`terrain`]: live planet state, digging, dumping, yields, mass, gravity.
//! - [`mesh`]: level-of-detail tiles and mesh buffers.

pub mod cube;
pub mod deposits;
pub mod geology;
pub mod mesh;
pub mod noise;
pub mod terrain;

pub use cube::Face;
pub use deposits::{Anomaly, Deposit, OreKind, OreMix, SurfaceHints};
pub use geology::{Material, Ores, PlanetSpec, Resource};
pub use mesh::{SurfaceInfo, TileId, TileMesh, build_tile_mesh, select_tiles};
pub use terrain::{EditResult, Excavation, Planet, ScanHit, ScanResult, Yield};
