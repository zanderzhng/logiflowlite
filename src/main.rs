use anyhow::{Context, Result, bail};
use base64::Engine;
use clap::{Parser, Subcommand, ValueEnum};
use fs2::FileExt;
use logiflowlite::autostart::{self, Action, Scope};
use logiflowlite::bridge::{ClipboardBridge, IncomingControl};
use logiflowlite::cluster::{self, ClusterState, ControlMessage, CursorHandoff, OwnershipToken};
use logiflowlite::config::{
    self, ClipboardConfig, FlowConfig, FlowDeviceConfig, NetworkConfig, NodeConfig,
};
use rand::RngCore;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_PORT: u16 = 45_831;
const OBSERVE_INTERVAL: Duration = Duration::from_millis(500);
const LOOP_INTERVAL: Duration = Duration::from_millis(20);
const CURSOR_WARP_RETRY: Duration = Duration::from_millis(250);
const MIN_STARTUP_SETTLE: Duration = Duration::from_secs(10);

#[derive(Parser)]
#[command(
    name = "logiflowlite",
    version,
    about = "Lightweight Logitech multi-computer device and clipboard switcher"
)]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    List,
    Scan,
    Init {
        #[arg(long)]
        node_id: String,
        #[arg(long)]
        force: bool,
    },
    MigrateV1 {
        #[arg(long)]
        node_id: String,
        #[arg(long)]
        local_address: String,
        #[arg(long)]
        local_host: u8,
        #[arg(long, default_value_t = 0)]
        priority: i32,
        #[arg(long)]
        peer_node: String,
        #[arg(long, default_value_t = 0)]
        peer_priority: i32,
    },
    Validate,
    Refresh,
    Doctor,
    Status,
    ListDisplays,
    Keygen,
    Run,
    Switch {
        target_node: String,
    },
    ClipboardListen,
    ClipboardSend {
        target_node: String,
    },
    #[cfg(target_os = "macos")]
    /// Select files in the macOS file picker and send only the confirmed selection.
    SendFiles {
        target_node: String,
    },
    ClipboardSelftest,
    Autostart {
        #[arg(long, value_enum, default_value_t = AutostartScope::User)]
        scope: AutostartScope,
        #[command(subcommand)]
        action: AutostartCommand,
    },
}

#[derive(Subcommand)]
enum AutostartCommand {
    Install,
    Uninstall,
    Start,
    Stop,
    Status,
}

#[derive(Clone, Copy, ValueEnum)]
enum AutostartScope {
    User,
    System,
}

impl From<AutostartScope> for Scope {
    fn from(value: AutostartScope) -> Self {
        match value {
            AutostartScope::User => Scope::User,
            AutostartScope::System => Scope::System,
        }
    }
}

#[derive(Default)]
struct RetryState {
    attempt: usize,
    next: Option<Instant>,
}

struct RuntimeHidState {
    local_confirmed: BTreeSet<String>,
    observe_pending: bool,
    pending_switches: HashMap<String, PendingSwitch>,
    next_observe: Instant,
    retries: HashMap<String, RetryState>,
}

struct PendingSwitch {
    target: String,
    token: OwnershipToken,
}

enum HidCommand {
    Observe,
    Switch {
        devices: Vec<FlowDeviceConfig>,
        target: String,
        token: OwnershipToken,
    },
}

enum HidEvent {
    Observed(Result<BTreeSet<String>>),
    Switched {
        device_ids: Vec<String>,
        target: String,
        token: OwnershipToken,
        result: Result<logiflowlite::hid::SwitchReport>,
    },
}

struct HidQueue {
    latest_switch: Option<(Vec<FlowDeviceConfig>, String, OwnershipToken)>,
    observe_requested: bool,
    stop: bool,
}

#[derive(Clone)]
struct HidCommands {
    shared: Arc<(Mutex<HidQueue>, Condvar)>,
}

impl HidCommands {
    fn request_observe(&self) -> Result<(), &'static str> {
        let (lock, ready) = &*self.shared;
        let mut queue = lock.lock().map_err(|_| "HID queue lock poisoned")?;
        queue.observe_requested = true;
        ready.notify_one();
        Ok(())
    }

    fn request_switch(
        &self,
        mut devices: Vec<FlowDeviceConfig>,
        target: String,
        token: OwnershipToken,
    ) -> Result<(), &'static str> {
        let (lock, ready) = &*self.shared;
        let mut queue = lock.lock().map_err(|_| "HID queue lock poisoned")?;
        if let Some((queued_devices, queued_target, queued_token)) = queue.latest_switch.as_mut()
            && *queued_target == target
            && *queued_token == token
        {
            for device in devices {
                if !queued_devices
                    .iter()
                    .any(|queued| queued.logical_id == device.logical_id)
                {
                    queued_devices.push(device);
                }
            }
        } else {
            queue.latest_switch = Some((std::mem::take(&mut devices), target, token));
        }
        ready.notify_one();
        Ok(())
    }

    fn next(&self) -> Option<HidCommand> {
        let (lock, ready) = &*self.shared;
        let mut queue = lock.lock().ok()?;
        loop {
            if queue.stop {
                return None;
            }
            if let Some((devices, target, token)) = queue.latest_switch.take() {
                return Some(HidCommand::Switch {
                    devices,
                    target,
                    token,
                });
            }
            if queue.observe_requested {
                queue.observe_requested = false;
                return Some(HidCommand::Observe);
            }
            queue = ready.wait(queue).ok()?;
        }
    }

    fn stop(&self) {
        let (lock, ready) = &*self.shared;
        if let Ok(mut queue) = lock.lock() {
            queue.stop = true;
            queue.latest_switch = None;
            queue.observe_requested = false;
            ready.notify_one();
        }
    }
}

struct HidWorker {
    commands: HidCommands,
    events: mpsc::Receiver<HidEvent>,
    _thread: thread::JoinHandle<()>,
}

impl HidWorker {
    fn start(cfg: FlowConfig) -> Self {
        let observe_cfg = cfg.clone();
        Self::start_with(
            move || confirmed_devices(&observe_cfg),
            move |devices, target| logiflowlite::hid::switch(&devices, &cfg.node_id, &target),
        )
    }

    fn start_with<O, S>(observe: O, switch: S) -> Self
    where
        O: Fn() -> Result<BTreeSet<String>> + Send + 'static,
        S: Fn(Vec<FlowDeviceConfig>, String) -> Result<logiflowlite::hid::SwitchReport>
            + Send
            + 'static,
    {
        let commands = HidCommands {
            shared: Arc::new((
                Mutex::new(HidQueue {
                    latest_switch: None,
                    observe_requested: false,
                    stop: false,
                }),
                Condvar::new(),
            )),
        };
        let worker_commands = commands.clone();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            while let Some(command) = worker_commands.next() {
                let execute = || match command {
                    HidCommand::Observe => HidEvent::Observed(observe()),
                    HidCommand::Switch {
                        devices,
                        target,
                        token,
                    } => {
                        let device_ids = devices
                            .iter()
                            .map(|device| device.logical_id.clone())
                            .collect();
                        let result = switch(devices, target.clone());
                        HidEvent::Switched {
                            device_ids,
                            target,
                            token,
                            result,
                        }
                    }
                };
                // The long-lived HID thread has no Cocoa event loop to drain
                // temporary objects created when opening and closing endpoints.
                #[cfg(target_os = "macos")]
                let event = objc2::rc::autoreleasepool(|_| execute());
                #[cfg(not(target_os = "macos"))]
                let event = execute();
                if event_tx.send(event).is_err() {
                    break;
                }
            }
        });
        Self {
            commands,
            events: event_rx,
            _thread: worker,
        }
    }

    fn stop(self) {
        self.commands.stop();
    }
}

#[derive(Default)]
struct ControlQueue {
    handoffs: VecDeque<ControlMessage>,
    heartbeat: Option<ControlMessage>,
    stop: bool,
}

struct ControlOutbox {
    shared: Arc<(Mutex<ControlQueue>, Condvar)>,
    _thread: thread::JoinHandle<()>,
}

impl ControlOutbox {
    fn start(bridge: ClipboardBridge) -> Self {
        let shared = Arc::new((Mutex::new(ControlQueue::default()), Condvar::new()));
        let worker_shared = shared.clone();
        let worker = thread::spawn(move || {
            loop {
                let message = {
                    let (queue, wake) = &*worker_shared;
                    let mut queue = queue.lock().unwrap();
                    while !queue.stop && queue.handoffs.is_empty() && queue.heartbeat.is_none() {
                        queue = wake.wait(queue).unwrap();
                    }
                    if queue.stop && queue.handoffs.is_empty() {
                        return;
                    }
                    queue
                        .handoffs
                        .pop_front()
                        .or_else(|| (!queue.stop).then(|| queue.heartbeat.take()).flatten())
                        .unwrap()
                };
                bridge.broadcast_control(&message);
            }
        });
        Self {
            shared,
            _thread: worker,
        }
    }

    fn send(&self, message: ControlMessage) {
        let (queue, wake) = &*self.shared;
        let mut queue = queue.lock().unwrap();
        match message {
            message @ ControlMessage::Heartbeat { .. } => queue.heartbeat = Some(message),
            message @ ControlMessage::Handoff { .. } => queue.handoffs.push_back(message),
        }
        wake.notify_one();
    }

    fn stop(self) {
        let (queue, wake) = &*self.shared;
        let mut queue = queue.lock().unwrap();
        queue.stop = true;
        queue.heartbeat = None;
        drop(queue);
        wake.notify_one();
        let _ = self._thread.join();
    }
}

fn main() {
    if let Err(error) = execute(Cli::parse()) {
        eprintln!("logiflowlite: {error:#}");
        std::process::exit(1);
    }
}

fn execute(cli: Cli) -> Result<()> {
    let config_path = cli
        .config
        .map(Ok)
        .unwrap_or_else(config::default_config_path)?;
    match cli.command {
        Command::List => {
            for line in logiflowlite::hid::list_raw()? {
                println!("{line}");
            }
        }
        Command::Scan => print_scan()?,
        Command::Init { node_id, force } => initialize(&config_path, node_id, force)?,
        Command::MigrateV1 {
            node_id,
            local_address,
            local_host,
            priority,
            peer_node,
            peer_priority,
        } => {
            let migrated = config::migrate_v1(
                &config_path,
                config::MigrationOptions {
                    node_id,
                    local_address,
                    local_host,
                    priority,
                    peer_node,
                    peer_priority,
                },
            )?;
            println!(
                "migrated {} to schema 2 for node {}; schema 1 backup retained",
                config_path.display(),
                migrated.node_id
            );
        }
        Command::Validate => validate(&config_path)?,
        Command::Refresh => refresh(&config_path)?,
        Command::Doctor => doctor(&config_path)?,
        Command::Status => status(&config_path)?,
        Command::ListDisplays => list_displays()?,
        Command::Keygen => {
            let mut key = [0u8; 32];
            rand::rng().fill_bytes(&mut key);
            println!("{}", base64::engine::general_purpose::STANDARD.encode(key));
        }
        Command::Run => run(&config_path)?,
        Command::Switch { target_node } => switch_command(&config_path, &target_node)?,
        Command::ClipboardListen => clipboard_listen(&config_path)?,
        Command::ClipboardSend { target_node } => {
            let cfg = load_with_logging(&config_path)?;
            ClipboardBridge::new(&cfg)?.send_current_to(&target_node)?;
        }
        #[cfg(target_os = "macos")]
        Command::SendFiles { target_node } => {
            let cfg = load_with_logging(&config_path)?;
            ClipboardBridge::new(&cfg)?.send_selected_to(&target_node)?;
        }
        Command::ClipboardSelftest => clipboard_selftest()?,
        Command::Autostart { scope, action } => {
            let action = match action {
                AutostartCommand::Install => Action::Install,
                AutostartCommand::Uninstall => Action::Uninstall,
                AutostartCommand::Start => Action::Start,
                AutostartCommand::Stop => Action::Stop,
                AutostartCommand::Status => Action::Status,
            };
            autostart::execute(action, &config_path, scope.into())?;
        }
    }
    Ok(())
}

fn print_scan() -> Result<()> {
    let devices = logiflowlite::hid::scan()?;
    if devices.is_empty() {
        bail!("no online Logitech devices support HID++ CHANGE_HOST");
    }
    for device in devices {
        println!(
            "id={} name={:?} hosts={} current={} feature={} direct={}",
            device.id(),
            device.name,
            device.host_count,
            device.current_host,
            device.feature_index,
            device.direct
        );
    }
    Ok(())
}

fn initialize(path: &Path, node_id: String, force: bool) -> Result<()> {
    if node_id.trim().is_empty() {
        bail!("node-id cannot be empty");
    }
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    let devices = logiflowlite::hid::scan()?
        .iter()
        .map(|device| device.config(&node_id))
        .collect();
    let cfg = FlowConfig {
        schema_version: 2,
        node_id: node_id.clone(),
        require_control: true,
        log_path: None,
        error_log_path: None,
        network: NetworkConfig {
            listen_address: "0.0.0.0".into(),
            listen_port: DEFAULT_PORT,
            shared_key: base64::engine::general_purpose::STANDARD.encode(key),
            heartbeat_interval_ms: 500,
            peer_timeout_ms: 3_000,
        },
        nodes: vec![NodeConfig {
            id: node_id,
            host: "127.0.0.1".into(),
            port: DEFAULT_PORT,
            priority: 0,
        }],
        devices,
        routes: vec![],
        clipboard: ClipboardConfig {
            enabled: true,
            max_transfer_megabytes: 256,
            received_files_directory: None,
        },
    };
    config::save(path, &cfg, force)?;
    println!(
        "wrote schema 2 config {} with {} device(s); add the other nodes, bindings, and routes before running",
        path.display(),
        cfg.devices.len()
    );
    Ok(())
}

fn validate(path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    println!(
        "valid: schema={} node={} nodes={} routes={} enabledDevices={} clipboard={}",
        cfg.schema_version,
        cfg.node_id,
        cfg.nodes.len(),
        cfg.routes.len(),
        cfg.devices.iter().filter(|device| device.enabled).count(),
        cfg.clipboard.enabled
    );
    Ok(())
}

fn refresh(path: &Path) -> Result<()> {
    let mut cfg = config::load(path)?;
    let local_node = cfg.node_id.clone();
    let discovered = logiflowlite::hid::scan()?;
    for device in &discovered {
        let existing = cfg.devices.iter_mut().find(|configured| {
            configured.bindings.get(&local_node).is_some_and(|binding| {
                binding.product_id().ok() == Some(device.product_id)
                    && binding.device_index == device.device_index
                    && binding.direct == device.direct
            })
        });
        if let Some(configured) = existing {
            configured.name = device.name.clone();
            configured.host_count = device.host_count;
            configured
                .bindings
                .insert(local_node.clone(), device.binding());
        } else {
            let mut configured = device.config(&local_node);
            configured.logical_id = unique_logical_id(&configured.logical_id, &cfg);
            cfg.devices.push(configured);
        }
    }
    config::save(path, &cfg, true)?;
    println!(
        "refreshed {} online device(s) for {}; kept {} configured device(s)",
        discovered.len(),
        cfg.node_id,
        cfg.devices.len()
    );
    Ok(())
}

fn unique_logical_id(base: &str, cfg: &FlowConfig) -> String {
    if !cfg.devices.iter().any(|device| device.logical_id == base) {
        return base.to_owned();
    }
    for suffix in 2.. {
        let candidate = format!("{base}-{suffix}");
        if !cfg
            .devices
            .iter()
            .any(|device| device.logical_id == candidate)
        {
            return candidate;
        }
    }
    unreachable!()
}

fn load_with_logging(path: &Path) -> Result<FlowConfig> {
    let cfg = config::load(path)?;
    let defaults = config::default_log_paths()?;
    logiflowlite::logging::configure(
        cfg.log_path.clone().unwrap_or(defaults.0),
        cfg.error_log_path.clone().unwrap_or(defaults.1),
    );
    Ok(cfg)
}

fn switch_command(path: &Path, target: &str) -> Result<()> {
    let cfg = load_with_logging(path)?;
    let report = logiflowlite::hid::switch(&cfg.devices, &cfg.node_id, target)?;
    println!(
        "requested={} failed={} unsupported={}",
        report.switched.len(),
        report.failed.len(),
        report.unsupported.len()
    );
    if !report.success() {
        bail!("no complete switch request was sent; run doctor for device details");
    }
    Ok(())
}

fn run(path: &Path) -> Result<()> {
    let cfg = load_with_logging(path)?;
    let _instance = acquire_instance(path)?;
    if !cfg.devices.iter().any(|device| device.enabled) {
        bail!("no devices are enabled in the config");
    }

    let shutdown_requested = Arc::new(AtomicBool::new(false));
    let signal = shutdown_requested.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))?;
    let listener_stop = Arc::new(AtomicBool::new(false));
    let bridge = ClipboardBridge::new(&cfg)?;
    let (control_tx, control_rx) = mpsc::channel();
    let listener = bridge.start(listener_stop.clone(), Some(control_tx))?;
    let outbox = ControlOutbox::start(bridge.clone());
    let hid_worker = HidWorker::start(cfg.clone());
    let cursor = logiflowlite::cursor::create()?;
    let state_path = cluster::state_path(path);
    let persisted = cluster::load_state(&state_path)?;
    let mut state = ClusterState::new(&cfg, persisted);
    cluster::save_state(&state_path, &state.persisted())?;

    match cursor.sample() {
        Ok(sample) => logiflowlite::logging::info(format!(
            "node={} owner={} peers={} devices={} desktop={}..{} x {}..{}",
            cfg.node_id,
            state.owner(),
            cfg.nodes.len().saturating_sub(1),
            cfg.devices.iter().filter(|device| device.enabled).count(),
            sample.left,
            sample.right,
            sample.top,
            sample.bottom
        )),
        Err(error) => logiflowlite::logging::info(format!(
            "node={} owner={} peers={} devices={}; cursor waiting: {error:#}",
            cfg.node_id,
            state.owner(),
            cfg.nodes.len().saturating_sub(1),
            cfg.devices.iter().filter(|device| device.enabled).count()
        )),
    }

    let now = Instant::now();
    let settle_until = now + startup_settle_duration(&cfg);
    let heartbeat_interval = Duration::from_millis(cfg.network.heartbeat_interval_ms);
    let mut next_heartbeat = now;
    let mut hid_state = RuntimeHidState {
        local_confirmed: BTreeSet::new(),
        observe_pending: false,
        pending_switches: HashMap::new(),
        next_observe: now,
        retries: HashMap::new(),
    };
    let mut armed = false;
    let mut last_owner = state.owner().to_owned();
    let mut next_cursor_error_log = now;
    let mut next_cursor_warp = now;

    while !shutdown_requested.load(Ordering::Relaxed) {
        let now = Instant::now();
        let token_changed = drain_controls(&control_rx, &mut state, &state_path);
        drain_hid_events(&hid_worker.events, &mut hid_state, now);
        if token_changed || state.owner() != last_owner {
            last_owner = state.owner().to_owned();
            reset_retries(&mut hid_state.retries, now);
            next_cursor_warp = now;
        }

        if now >= next_heartbeat {
            outbox.send(state.heartbeat(hid_state.local_confirmed.iter().cloned().collect()));
            next_heartbeat = now + heartbeat_interval;
        }

        if now >= settle_until {
            if let Some(candidate) = state.failover_candidate(now)
                && candidate == cfg.node_id
            {
                let message = state.claim(&candidate, None);
                cluster::save_state(&state_path, &state.persisted())?;
                outbox.send(message);
                reset_retries(&mut hid_state.retries, now);
                logiflowlite::logging::info(format!(
                    "claimed control after owner timeout; token={}:{}",
                    state.token().counter,
                    state.owner()
                ));
            }

            let mut positioned_from_handoff = false;
            if state.is_owner()
                && let Some(handoff) = state.pending_cursor_for_local_owner()
            {
                positioned_from_handoff = true;
                armed = false;
                if now >= next_cursor_warp {
                    match cursor.warp(handoff.edge, handoff.relative_along_edge) {
                        Ok(()) => {
                            state.clear_pending_cursor();
                            cluster::save_state(&state_path, &state.persisted())?;
                            logiflowlite::logging::info(format!(
                                "cursor positioned from handoff; token={}",
                                state.token().counter
                            ));
                        }
                        Err(error) => {
                            next_cursor_warp = now + CURSOR_WARP_RETRY;
                            if now >= next_cursor_error_log {
                                logiflowlite::logging::error(format!(
                                    "cursor handoff failed: {error:#}"
                                ));
                                next_cursor_error_log = now + Duration::from_secs(30);
                            }
                        }
                    }
                }
            }

            if !positioned_from_handoff {
                match cursor.sample() {
                    Ok(sample) => {
                        let route = state
                            .is_owner()
                            .then(|| cluster::match_route(&cfg, sample))
                            .flatten();
                        if edge_trigger(
                            &mut armed,
                            route.is_some(),
                            cfg.require_control,
                            sample.control_down,
                        ) && let Some(route) = route
                        {
                            if cfg.clipboard.enabled {
                                send_clipboard_async(
                                    bridge.clone(),
                                    route.target_node.clone(),
                                    path,
                                );
                            }
                            let message = state.claim(
                                &route.target_node,
                                Some(CursorHandoff {
                                    edge: route.target_edge,
                                    relative_along_edge: route.target_along,
                                }),
                            );
                            cluster::save_state(&state_path, &state.persisted())?;
                            outbox.send(message);
                            reset_retries(&mut hid_state.retries, now);
                            logiflowlite::logging::info(format!(
                                "handoff {} -> {}; token={}",
                                cfg.node_id,
                                route.target_node,
                                state.token().counter
                            ));
                        }
                    }
                    Err(error) if now >= next_cursor_error_log => {
                        logiflowlite::logging::error(format!("cursor unavailable: {error:#}"));
                        next_cursor_error_log = now + Duration::from_secs(30);
                    }
                    Err(_) => {}
                }
            }

            let owner_confirmed = if state.is_owner() {
                hid_state.local_confirmed.clone()
            } else {
                state.confirmed_by_owner()
            };
            reconcile_devices(
                &cfg,
                state.owner(),
                state.token(),
                &owner_confirmed,
                &mut hid_state,
                &hid_worker.commands,
                now,
            );
        }
        if now >= hid_state.next_observe && !hid_state.observe_pending {
            match hid_worker.commands.request_observe() {
                Ok(()) => hid_state.observe_pending = true,
                Err(error) => {
                    logiflowlite::logging::error(format!("HID worker stopped: {error}"));
                    hid_state.next_observe = now + OBSERVE_INTERVAL;
                }
            }
        }
        thread::sleep(LOOP_INTERVAL);
    }

    graceful_shutdown(
        &cfg,
        &outbox,
        &control_rx,
        &hid_worker,
        &mut state,
        &state_path,
        &mut hid_state,
    );
    hid_worker.stop();
    outbox.stop();
    listener_stop.store(true, Ordering::Relaxed);
    let _ = listener.join();
    Ok(())
}

fn send_clipboard_async(bridge: ClipboardBridge, target: String, _config: &Path) {
    #[cfg(target_os = "macos")]
    let config = _config.to_owned();
    thread::spawn(move || {
        if let Err(error) = bridge.send_current_to(&target) {
            logiflowlite::logging::error(format!("clipboard send to {target} failed: {error:#}"));
            #[cfg(target_os = "macos")]
            if error.is::<logiflowlite::clipboard::FileAccessDenied>() {
                // A separate main thread can run AppKit without blocking device switching.
                static PICKER: Mutex<()> = Mutex::new(());
                let Ok(_guard) = PICKER.try_lock() else {
                    return;
                };
                let result = std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .arg("--config")
                        .arg(config)
                        .arg("send-files")
                        .arg(target)
                        .status()
                });
                if !matches!(result, Ok(status) if status.success()) {
                    logiflowlite::logging::error(format!("file picker failed: {result:?}"));
                }
            }
        }
    });
}

fn confirmed_devices(cfg: &FlowConfig) -> Result<BTreeSet<String>> {
    let observations = logiflowlite::hid::observe(&cfg.devices, &cfg.node_id)?;
    Ok(observations
        .into_iter()
        .filter(|observation| {
            cfg.devices
                .iter()
                .find(|device| device.logical_id == observation.logical_id)
                .and_then(|device| device.bindings.get(&cfg.node_id))
                .is_some_and(|binding| binding.host == observation.current_host)
        })
        .map(|observation| observation.logical_id)
        .collect())
}

fn drain_hid_events(
    receiver: &mpsc::Receiver<HidEvent>,
    state: &mut RuntimeHidState,
    now: Instant,
) {
    while let Ok(event) = receiver.try_recv() {
        match event {
            HidEvent::Observed(result) => {
                state.observe_pending = false;
                state.next_observe = now + OBSERVE_INTERVAL;
                match result {
                    Ok(value) => state.local_confirmed = value,
                    Err(error) => logiflowlite::logging::error(format!(
                        "device observation failed: {error:#}"
                    )),
                }
            }
            HidEvent::Switched {
                device_ids,
                target,
                token,
                result,
            } => {
                for device in device_ids {
                    if state
                        .pending_switches
                        .get(&device)
                        .is_some_and(|pending| pending.target == target && pending.token == token)
                    {
                        state.pending_switches.remove(&device);
                    }
                }
                state.next_observe = now;
                match result {
                    Ok(report) if !report.failed.is_empty() => {
                        logiflowlite::logging::error(format!(
                            "device convergence failed for: {}",
                            report.failed.join(", ")
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => logiflowlite::logging::error(format!(
                        "device convergence failed: {error:#}"
                    )),
                }
            }
        }
    }
}

fn drain_controls(
    receiver: &mpsc::Receiver<IncomingControl>,
    state: &mut ClusterState,
    state_path: &Path,
) -> bool {
    let mut changed = false;
    while let Ok(incoming) = receiver.try_recv() {
        let before = state.token().clone();
        match state.accept(&incoming.source, incoming.message, Instant::now()) {
            Ok(_) => {
                if state.token() != &before {
                    changed = true;
                    if let Err(error) = cluster::save_state(state_path, &state.persisted()) {
                        logiflowlite::logging::error(format!(
                            "cannot persist cluster state: {error:#}"
                        ));
                    }
                }
            }
            Err(error) => logiflowlite::logging::error(format!(
                "invalid control message from {}: {error:#}",
                incoming.source
            )),
        }
    }
    changed
}

fn reset_retries(retries: &mut HashMap<String, RetryState>, now: Instant) {
    for retry in retries.values_mut() {
        retry.attempt = 0;
        retry.next = Some(now);
    }
}

fn reconcile_devices(
    cfg: &FlowConfig,
    owner: &str,
    token: &OwnershipToken,
    confirmed: &BTreeSet<String>,
    state: &mut RuntimeHidState,
    commands: &HidCommands,
    now: Instant,
) {
    state
        .retries
        .retain(|device, _| !confirmed.contains(device));
    let due: Vec<_> = cfg
        .devices
        .iter()
        .filter(|device| {
            device.enabled
                && !confirmed.contains(&device.logical_id)
                && device.bindings.contains_key(&cfg.node_id)
                && device.bindings.contains_key(owner)
                && state
                    .pending_switches
                    .get(&device.logical_id)
                    .is_none_or(|pending| pending.target != owner || pending.token != *token)
                && state
                    .retries
                    .get(&device.logical_id)
                    .and_then(|retry| retry.next)
                    .is_none_or(|next| now >= next)
        })
        .cloned()
        .collect();
    if due.is_empty() {
        return;
    }
    let scheduled: Vec<_> = due.iter().map(|device| device.logical_id.clone()).collect();
    if let Err(error) = commands.request_switch(due, owner.to_owned(), token.clone()) {
        logiflowlite::logging::error(format!("HID worker stopped: {error}"));
        return;
    }
    for device in scheduled {
        state.pending_switches.insert(
            device.clone(),
            PendingSwitch {
                target: owner.to_owned(),
                token: token.clone(),
            },
        );
        let retry = state.retries.entry(device).or_default();
        let delay = retry_delay(retry.attempt);
        retry.attempt = retry.attempt.saturating_add(1);
        retry.next = Some(now + delay);
    }
}

fn retry_delay(attempt: usize) -> Duration {
    const QUICK: [u64; 5] = [100, 250, 500, 1_000, 2_000];
    if let Some(delay) = QUICK.get(attempt) {
        return Duration::from_millis(*delay);
    }
    let shift = (attempt - QUICK.len()).min(4) as u32;
    Duration::from_millis((4_000u64 << shift).min(30_000))
}

fn edge_trigger(
    armed: &mut bool,
    route_present: bool,
    require_control: bool,
    control_down: bool,
) -> bool {
    if !route_present || (require_control && !control_down) {
        *armed = true;
        return false;
    }
    if !*armed {
        return false;
    }
    *armed = false;
    true
}

fn startup_settle_duration(cfg: &FlowConfig) -> Duration {
    Duration::from_millis(cfg.network.peer_timeout_ms).max(MIN_STARTUP_SETTLE)
}

fn graceful_shutdown(
    cfg: &FlowConfig,
    outbox: &ControlOutbox,
    receiver: &mpsc::Receiver<IncomingControl>,
    hid_worker: &HidWorker,
    state: &mut ClusterState,
    state_path: &Path,
    hid_state: &mut RuntimeHidState,
) {
    let now = Instant::now();
    let Some(candidate) = state.shutdown_candidate(now) else {
        return;
    };
    let message = state.claim(&candidate, None);
    let shutdown_token = state.token().clone();
    if let Err(error) = cluster::save_state(state_path, &state.persisted()) {
        logiflowlite::logging::error(format!("shutdown state save failed: {error:#}"));
    }
    outbox.send(message);
    reset_retries(&mut hid_state.retries, now);
    logiflowlite::logging::info(format!("shutdown handoff to {candidate}"));

    let required = cluster::supported_device_ids(cfg, &candidate);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        drain_controls(receiver, state, state_path);
        drain_hid_events(&hid_worker.events, hid_state, Instant::now());
        let confirmed = state.confirmed_by_owner();
        if required.is_subset(&confirmed) {
            break;
        }
        reconcile_devices(
            cfg,
            &candidate,
            &shutdown_token,
            &confirmed,
            hid_state,
            &hid_worker.commands,
            Instant::now(),
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn clipboard_listen(path: &Path) -> Result<()> {
    let cfg = load_with_logging(path)?;
    if !cfg.clipboard.enabled {
        bail!("clipboard is not enabled");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))?;
    ClipboardBridge::new(&cfg)?
        .start(stop, None)?
        .join()
        .map_err(|_| anyhow::anyhow!("clipboard listener panicked"))?;
    Ok(())
}

fn doctor(path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    println!("config: OK ({})", path.display());
    let online = logiflowlite::hid::scan()?;
    println!("node: {}", cfg.node_id);
    println!("HID++ devices: {} online", online.len());
    for configured in cfg.devices.iter().filter(|device| device.enabled) {
        let binding = configured.bindings.get(&cfg.node_id);
        let found = binding.is_some_and(|binding| {
            online.iter().any(|device| {
                device.product_id == binding.product_id().unwrap_or(0)
                    && device.device_index == binding.device_index
                    && device.direct == binding.direct
            })
        });
        println!(
            "  {} ({}) binding={} status={}",
            configured.name,
            configured.logical_id,
            if binding.is_some() {
                "configured"
            } else {
                "unsupported"
            },
            if found { "online" } else { "offline" }
        );
    }
    println!(
        "mesh: listen={}:{} peers={}",
        cfg.network.listen_address,
        cfg.network.listen_port,
        cfg.nodes.len().saturating_sub(1)
    );
    Ok(())
}

fn status(path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let state = cluster::load_state(&cluster::state_path(path))?;
    if let Some(state) = state {
        println!(
            "node={} owner={} token={} recent={}",
            cfg.node_id,
            state.token.node_id,
            state.token.counter,
            state.recent_owners.join(",")
        );
    } else {
        println!("node={} cluster state is not initialized", cfg.node_id);
    }
    match confirmed_devices(&cfg) {
        Ok(devices) => println!(
            "local confirmed devices: {}",
            devices.into_iter().collect::<Vec<_>>().join(",")
        ),
        Err(error) => println!("local device observation failed: {error:#}"),
    }
    Ok(())
}

fn list_displays() -> Result<()> {
    let cursor = logiflowlite::cursor::create()?;
    let sample = cursor.sample()?;
    println!(
        "virtual left={} right={} top={} bottom={} width={} height={}",
        sample.left,
        sample.right,
        sample.top,
        sample.bottom,
        sample.right - sample.left,
        sample.bottom - sample.top
    );
    Ok(())
}

fn clipboard_selftest() -> Result<()> {
    #[cfg(target_os = "macos")]
    logiflowlite::clipboard::selftest()?;
    let root = tempfile::tempdir()?;
    let source = root.path().join("source");
    fs::create_dir_all(source.join("empty"))?;
    fs::write(source.join("hello.txt"), "hello")?;
    let data = logiflowlite::archive::create(&[source], 1_000_000)?;
    let paths = logiflowlite::archive::extract(&data, &root.path().join("received"), 1_000_000)?;
    if fs::read_to_string(paths[0].join("hello.txt"))? != "hello" {
        bail!("archive self-test failed");
    }
    println!(
        "clipboard self-test passed: encryption tests run under cargo test; archive round-trip passed"
    );
    Ok(())
}

fn acquire_instance(config_path: &Path) -> Result<File> {
    let directory = config_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    let path = directory.join("run.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;
    file.try_lock_exclusive().with_context(|| {
        format!(
            "another LogiFlowLite instance is already running ({})",
            path.display()
        )
    })?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_schedule_reaches_thirty_second_cap() {
        assert_eq!(retry_delay(0), Duration::from_millis(100));
        assert_eq!(retry_delay(4), Duration::from_secs(2));
        assert_eq!(retry_delay(9), Duration::from_secs(30));
        assert_eq!(retry_delay(50), Duration::from_secs(30));
    }

    #[test]
    fn recovered_node_waits_longer_than_runtime_failover_timeout() {
        let mut cfg = test_config();
        cfg.network.peer_timeout_ms = 3_000;
        assert_eq!(startup_settle_duration(&cfg), Duration::from_secs(10));
        cfg.network.peer_timeout_ms = 12_000;
        assert_eq!(startup_settle_duration(&cfg), Duration::from_secs(12));
    }

    #[test]
    fn cursor_warp_stays_disarmed_until_pointer_leaves_edge() {
        let mut armed = false;
        assert!(!edge_trigger(&mut armed, true, true, true));
        assert!(!armed);

        assert!(!edge_trigger(&mut armed, false, true, true));
        assert!(armed);
        assert!(edge_trigger(&mut armed, true, true, true));
        assert!(!armed);
        assert!(!edge_trigger(&mut armed, true, true, true));
    }

    #[test]
    fn blocking_hid_observation_does_not_block_coordinator() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = HidWorker::start_with(
            move || {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(BTreeSet::from(["mouse".to_owned()]))
            },
            |_, _| Ok(logiflowlite::hid::SwitchReport::default()),
        );

        worker.commands.request_observe().unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        // The worker cannot finish until we release it. Check both coordinator
        // operations directly, independent of the host's timer granularity.
        let (queue, _) = &*worker.commands.shared;
        assert!(queue.try_lock().is_ok());
        assert!(matches!(
            worker.events.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        release_tx.send(()).unwrap();
        match worker.events.recv_timeout(Duration::from_secs(1)).unwrap() {
            HidEvent::Observed(Ok(devices)) => assert!(devices.contains("mouse")),
            _ => panic!("unexpected HID worker result"),
        }
        worker.stop();
    }

    #[test]
    fn hid_worker_prioritizes_and_coalesces_latest_switch() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let order = Arc::new(Mutex::new(Vec::new()));
        let observe_order = order.clone();
        let switch_order = order.clone();
        let observe_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let closure_count = observe_count.clone();
        let worker = HidWorker::start_with(
            move || {
                let count = closure_count.fetch_add(1, Ordering::SeqCst);
                observe_order.lock().unwrap().push("observe".to_owned());
                if count == 0 {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                }
                Ok(BTreeSet::new())
            },
            move |_, target| {
                switch_order
                    .lock()
                    .unwrap()
                    .push(format!("switch:{target}"));
                Ok(logiflowlite::hid::SwitchReport::default())
            },
        );

        worker.commands.request_observe().unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.commands.request_observe().unwrap();
        worker
            .commands
            .request_switch(
                vec![],
                "old".to_owned(),
                OwnershipToken {
                    counter: 1,
                    node_id: "old".to_owned(),
                },
            )
            .unwrap();
        let latest = OwnershipToken {
            counter: 2,
            node_id: "latest".to_owned(),
        };
        worker
            .commands
            .request_switch(vec![], "latest".to_owned(), latest.clone())
            .unwrap();
        release_tx.send(()).unwrap();

        assert!(matches!(
            worker.events.recv_timeout(Duration::from_secs(1)).unwrap(),
            HidEvent::Observed(_)
        ));
        match worker.events.recv_timeout(Duration::from_secs(1)).unwrap() {
            HidEvent::Switched { target, token, .. } => {
                assert_eq!(target, "latest");
                assert_eq!(token, latest);
            }
            _ => panic!("switch did not take priority over observation"),
        }
        assert!(matches!(
            worker.events.recv_timeout(Duration::from_secs(1)).unwrap(),
            HidEvent::Observed(_)
        ));
        assert_eq!(
            *order.lock().unwrap(),
            ["observe", "switch:latest", "observe"]
        );
        worker.stop();
    }

    fn test_config() -> FlowConfig {
        FlowConfig {
            schema_version: 2,
            node_id: "a".into(),
            require_control: true,
            log_path: None,
            error_log_path: None,
            network: NetworkConfig {
                listen_address: "127.0.0.1".into(),
                listen_port: DEFAULT_PORT,
                shared_key: base64::engine::general_purpose::STANDARD.encode([0u8; 32]),
                heartbeat_interval_ms: 500,
                peer_timeout_ms: 3_000,
            },
            nodes: vec![NodeConfig {
                id: "a".into(),
                host: "127.0.0.1".into(),
                port: DEFAULT_PORT,
                priority: 0,
            }],
            devices: vec![],
            routes: vec![],
            clipboard: ClipboardConfig {
                enabled: false,
                max_transfer_megabytes: 1,
                received_files_directory: None,
            },
        }
    }
}
