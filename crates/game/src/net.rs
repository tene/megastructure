//! Co-op over the local network.
//!
//! One player hosts: their game owns the world (terrain, machines, the
//! factory simulation) and everyone else's game mirrors it. Players move
//! themselves and send requests ("dig here", "build a drill there") that the
//! host carries out, so there is exactly one version of the world.
//!
//! - Machines, conveyors, avatars and the shared inventory are replicated
//!   entities (bevy_replicon over renet's UDP transport).
//! - Terrain is too big to replicate, but edits are deterministic, so the
//!   host sends the list of edits and every peer applies them itself. A late
//!   joiner gets the seed and every edit so far.
//! - Finding a game: a joining player broadcasts a small "anyone hosting?"
//!   UDP packet on the local network and the host answers with its game
//!   port. See [`discovery`].

pub mod discovery;

use crate::factory::{Conveyor, ConveyorFlow, Machine, MachineKind, MachineStatus, Placed};
use crate::player::{Player, Tool};
use crate::terrain::{BodyId, PlanetRes, TerrainEdited, TerrainLog, TerrainOp, apply_and_mark};
use bevy::ecs::entity::MapEntities;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use bevy_replicon_renet::{
    RenetChannelsExt, RenetClient, RenetServer, RepliconRenetPlugins,
    netcode::{
        ClientAuthentication, NetcodeClientTransport, NetcodeErrorEvent, NetcodeServerTransport,
        ServerAuthentication, ServerConfig,
    },
    renet::ConnectionConfig,
};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Mutex;
use std::sync::mpsc::Receiver;
use std::time::SystemTime;

/// UDP port for game traffic.
pub const GAME_PORT: u16 = 5000;
/// UDP port the host listens on for "anyone hosting?" broadcasts.
pub const DISCOVERY_PORT: u16 = 5001;
/// Bumped whenever the wire format changes, so mismatched builds refuse to
/// connect instead of desyncing.
const PROTOCOL_ID: u64 = 0x4d45_4741_0001;
/// Most players in one game, besides the host.
const MAX_CLIENTS: usize = 8;
/// How often players send their position, Hz.
const POSE_HZ: f32 = 20.0;

/// How this game was started, from the command line.
#[derive(Clone, Copy, Debug)]
pub enum Launch {
    /// No networking at all.
    Solo,
    /// Host a game others can join (the default).
    Host,
    /// Look for a game on the local network and join it.
    Search,
    /// Join the game at this address.
    Join(SocketAddr),
}

impl Launch {
    /// `megastructure [host | solo | join [ADDRESS[:PORT]]]`
    /// Reads the role from the command line (with save flags taken out).
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            [] | ["host"] => Ok(Launch::Host),
            ["solo"] => Ok(Launch::Solo),
            ["join"] => Ok(Launch::Search),
            ["join", addr] => parse_addr(addr).map(Launch::Join),
            _ => Err(
                "usage: megastructure [host | solo] [--world NAME] [--new] | join [ADDRESS[:PORT]]"
                    .into(),
            ),
        }
    }
}

fn parse_addr(s: &str) -> Result<SocketAddr, String> {
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Ok(a);
    }
    s.parse::<std::net::IpAddr>()
        .map(|ip| SocketAddr::new(ip, GAME_PORT))
        .map_err(|_| format!("not an address: {s}"))
}

/// Who runs the world in this game.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Solo,
    Host,
    Client,
}

/// Run condition: this game owns the world (hosting or playing alone).
pub fn is_authority(role: Res<Role>) -> bool {
    *role != Role::Client
}

/// Run condition: joined someone else's game.
pub fn is_client(role: Res<Role>) -> bool {
    *role == Role::Client
}

#[derive(States, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GameState {
    /// Joining: waiting for the host to send the world.
    #[default]
    Connecting,
    Playing,
}

/// This player's avatar id. The host is 0.
#[derive(Resource, Clone, Copy)]
pub struct LocalId(pub u64);

/// The host this player is joining.
#[derive(Resource, Clone, Copy)]
struct HostAddr(SocketAddr);

/// One line for the HUD about the connection.
#[derive(Resource, Default)]
pub struct NetStatus(pub String);

/// A player's body, as everyone else sees it.
#[derive(Component, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Avatar {
    pub id: u64,
    /// Feet position.
    pub pos: [f32; 3],
    /// Look direction.
    pub look: [f32; 3],
    /// Which body they're on.
    pub body: BodyId,
}

/// What the team has dug up together. One replicated entity has this.
#[derive(Component, Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct TeamStats {
    /// kg by [`planet::Resource`] index.
    pub mined: [f64; planet::Resource::COUNT],
    /// Waste rock the drills have dug, kg.
    pub tailings: f64,
}

/// A player's position, sent to the host a few times a second.
#[derive(Message, Serialize, Deserialize, Clone, Copy, Debug)]
struct Pose {
    id: u64,
    pos: [f32; 3],
    look: [f32; 3],
    body: BodyId,
}

/// Dig (or dump rubble) where a player is pointing.
#[derive(Event, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct DigRequest {
    pub target: [f32; 3],
    pub radius: f32,
    pub dump: bool,
    pub body: crate::terrain::BodyId,
}

/// Build a machine.
#[derive(Event, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct BuildRequest {
    pub kind: MachineKind,
    pub point: [f32; 3],
    pub body: crate::terrain::BodyId,
}

/// Run a conveyor between two machines.
#[derive(Event, MapEntities, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct LinkRequest {
    #[entities]
    pub from: Entity,
    #[entities]
    pub to: Entity,
}

/// Remove a machine and its conveyors.
#[derive(Event, MapEntities, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct RemoveRequest {
    #[entities]
    pub machine: Entity,
}

/// Step a smelter or assembler on to its next recipe.
#[derive(Event, MapEntities, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct RecipeRequest {
    #[entities]
    pub machine: Entity,
}

/// The host's answer to a request, for the requester's HUD.
#[derive(Event, Serialize, Deserialize, Clone, Debug)]
pub struct ActionResult(pub String);

/// Terrain, host to players. One message type (so one ordered channel), so
/// the welcome always arrives before the edits that follow it.
#[derive(Message, Serialize, Deserialize, Clone, Debug)]
enum TerrainSync {
    Welcome { seed: u32 },
    Ops(Vec<(BodyId, TerrainOp)>),
}

/// The host's bookkeeping of who has the world.
#[derive(Resource, Default)]
struct Peers {
    /// Connected and sent the world so far.
    synced: Vec<Entity>,
    /// Connected, waiting for the world.
    waiting: Vec<Entity>,
    /// Avatar entity for each connected player.
    avatars: HashMap<Entity, Entity>,
}

/// LAN search in progress: the background thread reports a host here.
#[derive(Resource)]
struct Search(Mutex<Receiver<SocketAddr>>);

pub struct NetPlugin {
    pub launch: Launch,
    pub seed: u32,
}

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        // Registration order must match on every peer: keep it all here.
        app.add_plugins((RepliconPlugins, RepliconRenetPlugins))
            .replicate::<Machine>()
            .replicate::<Placed>()
            .replicate::<MachineStatus>()
            .replicate::<Conveyor>()
            .replicate::<ConveyorFlow>()
            .replicate::<Avatar>()
            .replicate::<TeamStats>()
            .replicate::<crate::progress::Progress>()
            .replicate::<crate::power::PowerStats>()
            .replicate::<crate::sky::WorldClock>()
            .replicate::<crate::swarm::ColonyView>()
            .add_client_message::<Pose>(Channel::Unreliable)
            .add_client_event::<DigRequest>(Channel::Ordered)
            .add_client_event::<BuildRequest>(Channel::Ordered)
            .add_mapped_client_event::<LinkRequest>(Channel::Ordered)
            .add_mapped_client_event::<RemoveRequest>(Channel::Ordered)
            .add_mapped_client_event::<RecipeRequest>(Channel::Ordered)
            .add_server_event::<ActionResult>(Channel::Ordered)
            .add_server_message::<TerrainSync>(Channel::Ordered)
            .init_resource::<NetStatus>()
            .init_resource::<Peers>()
            .add_observer(show_action_result)
            .add_observer(on_client_authorized)
            .add_observer(on_client_left)
            .add_observer(on_netcode_error);

        let launch = self.launch;
        let seed = self.seed;
        match launch {
            Launch::Solo | Launch::Host => {
                let role = if matches!(launch, Launch::Host) {
                    Role::Host
                } else {
                    Role::Solo
                };
                app.insert_resource(role)
                    .insert_resource(LocalId(0))
                    .insert_resource(PlanetRes::new(seed))
                    .insert_state(GameState::Playing)
                    .add_systems(Startup, start_host)
                    .add_systems(OnEnter(GameState::Playing), spawn_shared);
            }
            Launch::Search | Launch::Join(_) => {
                let id = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(1, |d| d.as_nanos() as u64)
                    | 1;
                app.insert_resource(Role::Client)
                    .insert_resource(LocalId(id))
                    .insert_state(GameState::Connecting);
                match launch {
                    Launch::Join(addr) => {
                        app.add_systems(Startup, move |c: Commands, ch: Res<RepliconChannels>| {
                            connect(c, &ch, addr, id)
                        });
                    }
                    _ => {
                        app.add_systems(Startup, start_search);
                    }
                }
            }
        }

        app.add_systems(
            PreUpdate,
            (
                receive_terrain.run_if(is_client),
                receive_poses.run_if(is_authority),
            )
                .after(ClientSystems::Receive)
                .after(ServerSystems::Receive),
        )
        .add_systems(
            Update,
            (
                poll_search.run_if(resource_exists::<Search>),
                client_status.run_if(is_client),
                send_pose.run_if(in_state(GameState::Playing)),
                (dress_avatars, move_avatars).chain(),
            ),
        )
        .add_systems(
            PostUpdate,
            send_terrain
                .run_if(is_authority)
                .run_if(in_state(GameState::Playing))
                .before(ServerSystems::Send),
        );
    }
}

fn connection_config(channels: &RepliconChannels) -> ConnectionConfig {
    ConnectionConfig {
        server_channels_config: channels.server_configs(),
        client_channels_config: channels.client_configs(),
        ..default()
    }
}

/// Opens the game to the network, if hosting.
fn start_host(
    mut commands: Commands,
    channels: Res<RepliconChannels>,
    role: Res<Role>,
    mut status: ResMut<NetStatus>,
) {
    if *role != Role::Host {
        status.0 = "Playing alone".into();
        return;
    }
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, GAME_PORT)) {
        Ok(s) => s,
        Err(e) => {
            warn!("can't host on port {GAME_PORT}: {e}");
            status.0 = format!("Can't host (port {GAME_PORT}: {e}); playing alone");
            commands.insert_resource(Role::Solo);
            return;
        }
    };
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let config = ServerConfig {
        current_time: now,
        max_clients: MAX_CLIENTS,
        protocol_id: PROTOCOL_ID,
        authentication: ServerAuthentication::Unsecure,
        public_addresses: Vec::new(),
    };
    let transport = match NetcodeServerTransport::new(config, socket) {
        Ok(t) => t,
        Err(e) => {
            warn!("can't start server: {e}");
            status.0 = format!("Can't host ({e}); playing alone");
            commands.insert_resource(Role::Solo);
            return;
        }
    };
    commands.insert_resource(RenetServer::new(connection_config(&channels)));
    commands.insert_resource(transport);
    let lan = discovery::start_responder(GAME_PORT);
    let ip = discovery::local_ip().map_or("this computer".into(), |ip| ip.to_string());
    status.0 = match lan {
        Ok(()) => format!("Hosting on {ip}:{GAME_PORT}, visible on your network"),
        Err(e) => {
            warn!("LAN discovery off: {e}");
            format!("Hosting on {ip}:{GAME_PORT} (not discoverable: {e})")
        }
    };
    info!("{}", status.0);
}

/// The team inventory.
fn spawn_shared(mut commands: Commands) {
    commands.spawn((
        TeamStats::default(),
        crate::power::PowerStats::default(),
        crate::sky::WorldClock::default(),
        crate::progress::Progress {
            reached: crate::progress::starting_milestone(),
            // For testing the swarm's look: MEGA_LAUNCHED=kg.
            launched: std::env::var("MEGA_LAUNCHED")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0),
            ..default()
        },
        Replicated,
    ));
}

fn start_search(mut commands: Commands, mut status: ResMut<NetStatus>) {
    match discovery::start_search() {
        Ok(rx) => {
            commands.insert_resource(Search(Mutex::new(rx)));
            status.0 = "Looking for a game on your network...".into();
        }
        Err(e) => status.0 = format!("Can't search the network: {e}"),
    }
}

fn poll_search(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut waited: Local<f32>,
    search: Res<Search>,
    channels: Res<RepliconChannels>,
    id: Res<LocalId>,
    mut status: ResMut<NetStatus>,
) {
    *waited += time.delta_secs();
    if *waited > 8.0 && !status.0.starts_with("Still") {
        status.0 = format!(
            "Still looking for a game on your network. Is someone hosting? You can also \
             join directly with `join ADDRESS`, using the address on the host's screen. \
             (The host also needs UDP {DISCOVERY_PORT} open.)"
        );
    }
    let found = search.0.lock().ok().and_then(|rx| rx.try_recv().ok());
    if let Some(addr) = found {
        commands.remove_resource::<Search>();
        connect(commands, &channels, addr, id.0);
    }
}

fn connect(mut commands: Commands, channels: &RepliconChannels, addr: SocketAddr, id: u64) {
    info!("joining {addr}");
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let bind = if addr.is_ipv6() {
        SocketAddr::from(([0u16; 8], 0))
    } else {
        SocketAddr::from(([0, 0, 0, 0], 0))
    };
    let transport = UdpSocket::bind(bind)
        .map_err(|e| e.to_string())
        .and_then(|s| {
            NetcodeClientTransport::new(
                now,
                ClientAuthentication::Unsecure {
                    client_id: id,
                    protocol_id: PROTOCOL_ID,
                    server_addr: addr,
                    user_data: None,
                },
                s,
            )
            .map_err(|e| e.to_string())
        });
    match transport {
        Ok(t) => {
            commands.insert_resource(RenetClient::new(connection_config(channels)));
            commands.insert_resource(t);
            commands.insert_resource(HostAddr(addr));
            commands.insert_resource(NetStatus(format!("Joining {addr}...")));
        }
        Err(e) => commands.insert_resource(NetStatus(format!("Can't join {addr}: {e}"))),
    }
}

/// Player: explains why joining failed, in words that point at the fix.
fn on_netcode_error(
    err: On<NetcodeErrorEvent>,
    mut commands: Commands,
    host: Option<Res<HostAddr>>,
    mut status: ResMut<NetStatus>,
) {
    // The connection is over: stop the transport so it doesn't keep
    // failing every frame.
    commands.remove_resource::<RenetClient>();
    commands.remove_resource::<NetcodeClientTransport>();
    let addr = host.map_or("the host".into(), |h| h.0.to_string());
    let text = err.0.to_string();
    status.0 = if text.contains("no more servers") || text.contains("timed out") {
        // Never heard back. On macOS this is nearly always Local Network
        // privacy (the terminal running the game must be allowed); else a
        // firewall dropping UDP.
        format!(
            "Couldn't reach {addr}. On macOS, allow your terminal app in System Settings > \
             Privacy & Security > Local Network on both computers, and allow megastructure \
             incoming connections in both computers' firewalls (UDP {GAME_PORT}-{DISCOVERY_PORT})."
        )
    } else if text.contains("No route to host") || text.contains("os error 65") {
        format!(
            "Can't send to {addr} ({text}). On macOS, allow your terminal app in System \
             Settings > Privacy & Security > Local Network, quit and reopen it, and run \
             the game outside tmux or screen."
        )
    } else {
        format!("Network error with {addr}: {text}")
    };
    warn!("{}", status.0);
}

fn client_status(
    state: Res<State<ClientState>>,
    game: Res<State<GameState>>,
    host: Option<Res<HostAddr>>,
    mut status: ResMut<NetStatus>,
    mut was: Local<Option<ClientState>>,
) {
    let now = *state.get();
    if *was == Some(now) {
        return;
    }
    let addr = host
        .map(|h| h.0.to_string())
        .unwrap_or_else(|| "the host".into());
    match now {
        ClientState::Connecting => status.0 = format!("Joining {addr}..."),
        ClientState::Connected => {
            status.0 = if *game.get() == GameState::Playing {
                format!("Playing on {addr}")
            } else {
                format!("Connected to {addr}, loading the world...")
            }
        }
        ClientState::Disconnected if was.is_some() => {
            status.0 = format!("Lost connection to {addr}");
        }
        ClientState::Disconnected => return,
    }
    *was = Some(now);
}

/// Host: a player finished connecting; send them the world next frame.
fn on_client_authorized(add: On<Add<AuthorizedClient>>, mut peers: ResMut<Peers>) {
    peers.waiting.push(add.entity);
}

fn on_client_left(
    remove: On<Remove<ConnectedClient>>,
    mut peers: ResMut<Peers>,
    mut commands: Commands,
) {
    let e = remove.entity;
    peers.synced.retain(|&c| c != e);
    peers.waiting.retain(|&c| c != e);
    if let Some(avatar) = peers.avatars.remove(&e) {
        commands.entity(avatar).despawn();
    }
}

/// Host: sends new terrain edits to everyone, and the whole world to
/// players who just joined.
fn send_terrain(
    mut log: ResMut<TerrainLog>,
    planet: Res<PlanetRes>,
    mut peers: ResMut<Peers>,
    mut out: MessageWriter<ToClients<TerrainSync>>,
) {
    const CHUNK: usize = 2048;
    let to = |c: Entity| SendTargets::Single(ClientId::Client(c));
    let peers = &mut *peers;
    // Edits since last time, as they happened, to the players who have the
    // rest. (The log itself folds a pit's steps together, so its length
    // doesn't say what's new.)
    let new = std::mem::take(&mut log.unsent);
    if !new.is_empty() {
        for &c in &peers.synced {
            for chunk in new.chunks(CHUNK) {
                out.write(ToClients {
                    targets: to(c),
                    message: TerrainSync::Ops(chunk.to_vec()),
                });
            }
        }
    }
    for c in peers.waiting.drain(..) {
        info!(
            "sending the world ({} edits) to a new player",
            log.ops.len()
        );
        out.write(ToClients {
            targets: to(c),
            message: TerrainSync::Welcome {
                seed: planet.seed(),
            },
        });
        for chunk in log.ops.chunks(CHUNK) {
            out.write(ToClients {
                targets: to(c),
                message: TerrainSync::Ops(chunk.to_vec()),
            });
        }
        peers.synced.push(c);
    }
}

/// Player: builds the world from the host's seed and edits.
fn receive_terrain(
    mut commands: Commands,
    mut msgs: MessageReader<TerrainSync>,
    mut planet: Option<ResMut<PlanetRes>>,
    mut edited: MessageWriter<TerrainEdited>,
    mut next: ResMut<NextState<GameState>>,
    mut status: ResMut<NetStatus>,
) {
    let mut fresh: Option<PlanetRes> = None;
    for m in msgs.read() {
        match m {
            TerrainSync::Welcome { seed } => {
                fresh = Some(PlanetRes::new(*seed));
            }
            TerrainSync::Ops(ops) => {
                for &(body, op) in ops {
                    if let Some(p) = fresh.as_mut() {
                        if (body as usize) < p.bodies.len() {
                            op.apply(p.body_mut(body));
                        }
                    } else if let Some(p) = planet.as_mut()
                        && (body as usize) < p.bodies.len()
                    {
                        apply_and_mark(p, body, &mut edited, op);
                    }
                }
            }
        }
    }
    if let Some(mut p) = fresh {
        if let Some(old) = planet {
            // A second welcome (reconnecting) replaces the world.
            p.here = old.here;
            commands.insert_resource(p);
        } else {
            info!("world received");
            status.0 = status.0.replace("loading the world...", "playing");
            commands.insert_resource(p);
            next.set(GameState::Playing);
        }
    }
}

fn show_action_result(result: On<ActionResult>, mut tool: ResMut<Tool>) {
    tool.last_action = result.0.clone();
}

/// Everyone: tells the host where this player is. On the host itself this
/// arrives straight back as a local message.
fn send_pose(
    time: Res<Time>,
    mut timer: Local<f32>,
    id: Res<LocalId>,
    players: Query<&Player>,
    planet: Option<Res<PlanetRes>>,
    mut out: MessageWriter<Pose>,
) {
    *timer -= time.delta_secs();
    if *timer > 0.0 {
        return;
    }
    *timer = 1.0 / POSE_HZ;
    if let (Ok(p), Some(planet)) = (players.single(), planet) {
        out.write(Pose {
            id: id.0,
            pos: p.pos.into(),
            look: p.look_dir().into(),
            body: planet.here,
        });
    }
}

/// Host: moves each player's avatar to where they say they are.
fn receive_poses(
    mut commands: Commands,
    mut poses: MessageReader<FromClient<Pose>>,
    mut peers: ResMut<Peers>,
    mut host_avatar: Local<Option<Entity>>,
    mut avatars: Query<&mut Avatar>,
) {
    for pose in poses.read() {
        let avatar = Avatar {
            id: pose.id,
            pos: pose.pos,
            look: pose.look,
            body: pose.body,
        };
        let existing = match pose.client_id {
            ClientId::Server => *host_avatar,
            ClientId::Client(c) => peers.avatars.get(&c).copied(),
        };
        if let Some(e) = existing {
            // Not there yet if spawned earlier this frame.
            if let Ok(mut a) = avatars.get_mut(e) {
                *a = avatar;
            }
            continue;
        }
        let e = commands.spawn((avatar, Replicated)).id();
        match pose.client_id {
            ClientId::Server => *host_avatar = Some(e),
            ClientId::Client(c) => {
                peers.avatars.insert(c, e);
            }
        }
    }
}

/// Marks an avatar that has been given a body (or is our own).
#[derive(Component)]
struct AvatarBody;

type AvatarAssets = (
    Handle<Mesh>,
    Handle<Mesh>,
    Handle<StandardMaterial>,
    Handle<StandardMaterial>,
);

/// Gives other players' avatars a body.
fn dress_avatars(
    mut commands: Commands,
    id: Res<LocalId>,
    avatars: Query<(Entity, &Avatar), Without<AvatarBody>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut assets: Local<Option<AvatarAssets>>,
) {
    for (e, a) in &avatars {
        if a.id == id.0 {
            commands.entity(e).insert(AvatarBody);
            continue;
        }
        let (body, visor, suit, glass) = assets
            .get_or_insert_with(|| {
                (
                    meshes.add(Capsule3d::new(0.35, 1.0)),
                    meshes.add(Cuboid::new(0.5, 0.22, 0.2)),
                    materials.add(StandardMaterial {
                        base_color: Color::srgb(0.95, 0.95, 0.92),
                        perceptual_roughness: 0.5,
                        ..default()
                    }),
                    materials.add(StandardMaterial {
                        base_color: Color::srgb(0.95, 0.6, 0.1),
                        emissive: LinearRgba::rgb(0.6, 0.3, 0.05),
                        ..default()
                    }),
                )
            })
            .clone();
        commands
            .entity(e)
            .insert((AvatarBody, avatar_transform(a), Visibility::default()))
            .with_children(|c| {
                c.spawn((
                    Mesh3d(body),
                    MeshMaterial3d(suit),
                    Transform::from_xyz(0.0, 0.85, 0.0),
                ));
                c.spawn((
                    Mesh3d(visor),
                    MeshMaterial3d(glass),
                    Transform::from_xyz(0.0, 1.45, -0.3),
                ));
            });
    }
}

fn avatar_transform(a: &Avatar) -> Transform {
    let pos = Vec3::from(a.pos);
    let up = pos.normalize_or(Vec3::Y);
    let look = Vec3::from(a.look);
    let flat = (look - up * look.dot(up)).normalize_or(up.any_orthonormal_vector());
    Transform::from_translation(pos).looking_to(flat, up)
}

/// Glides avatars toward their latest position, so they move smoothly
/// between updates.
fn move_avatars(
    time: Res<Time>,
    planet: Option<Res<PlanetRes>>,
    mut avatars: Query<(&Avatar, &mut Transform, &mut Visibility), With<AvatarBody>>,
) {
    let k = 1.0 - (-time.delta_secs() * 15.0).exp();
    let here = planet.map_or(0, |p| p.here);
    for (a, mut tf, mut vis) in &mut avatars {
        // Players on another body aren't drawn here.
        vis.set_if_neq(if a.body == here {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        let target = avatar_transform(a);
        if tf.translation.distance(target.translation) > 20.0 {
            *tf = target;
        } else {
            tf.translation = tf.translation.lerp(target.translation, k);
            tf.rotation = tf.rotation.slerp(target.rotation, k);
        }
    }
}

/// Reports a request's outcome to whoever made it.
pub fn reply(commands: &mut Commands, to: ClientId, text: impl Into<String>) {
    commands.server_trigger(ToClients {
        targets: SendTargets::Single(to),
        message: ActionResult(text.into()),
    });
}
