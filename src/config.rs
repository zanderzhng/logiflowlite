use crate::{Edge, opposite};
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

fn schema_version() -> u32 {
    2
}
fn control_default() -> bool {
    true
}
fn enabled_default() -> bool {
    true
}
fn listen_address() -> String {
    "0.0.0.0".into()
}
fn port() -> u16 {
    45_831
}
fn transfer_limit() -> u32 {
    256
}
fn heartbeat_interval() -> u64 {
    500
}
fn peer_timeout() -> u64 {
    3_000
}
fn display_id() -> String {
    "virtual".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlowConfig {
    #[serde(default = "schema_version")]
    pub schema_version: u32,
    pub node_id: String,
    #[serde(default = "control_default")]
    pub require_control: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_log_path: Option<PathBuf>,
    pub network: NetworkConfig,
    #[serde(default)]
    pub nodes: Vec<NodeConfig>,
    #[serde(default)]
    pub devices: Vec<FlowDeviceConfig>,
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    pub clipboard: ClipboardConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlowDeviceConfig {
    pub logical_id: String,
    pub kind: DeviceKind,
    pub name: String,
    pub host_count: u8,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default)]
    pub bindings: BTreeMap<String, DeviceBinding>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceBinding {
    pub host: u8,
    pub product_id: String,
    pub device_index: u8,
    pub feature_index: u8,
    pub direct: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver_id: Option<String>,
}

impl DeviceBinding {
    pub fn product_id(&self) -> Result<u16> {
        u16::from_str_radix(self.product_id.trim_start_matches("0x"), 16)
            .context("invalid productId")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkConfig {
    #[serde(default = "listen_address")]
    pub listen_address: String,
    #[serde(default = "port")]
    pub listen_port: u16,
    pub shared_key: String,
    #[serde(default = "heartbeat_interval")]
    pub heartbeat_interval_ms: u64,
    #[serde(default = "peer_timeout")]
    pub peer_timeout_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeConfig {
    pub id: String,
    pub host: String,
    #[serde(default = "port")]
    pub port: u16,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipboardConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "transfer_limit")]
    pub max_transfer_megabytes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_files_directory: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteConfig {
    pub from: RouteEndpoint,
    pub to: RouteEndpoint,
    #[serde(default)]
    pub reverse_along_edge: bool,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteEndpoint {
    pub node: String,
    #[serde(default = "display_id")]
    pub display: String,
    pub edge: Edge,
    #[serde(default = "full_range")]
    pub range: [f64; 2],
}

pub struct MigrationOptions {
    pub node_id: String,
    pub local_address: String,
    pub local_host: u8,
    pub priority: i32,
    pub peer_node: String,
    pub peer_priority: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyConfig {
    #[serde(default)]
    schema_version: Option<u32>,
    edge: Edge,
    target_host: u8,
    #[serde(default = "control_default")]
    require_control: bool,
    #[serde(default)]
    log_path: Option<PathBuf>,
    #[serde(default)]
    error_log_path: Option<PathBuf>,
    #[serde(default)]
    devices: Vec<LegacyDevice>,
    clipboard: LegacyClipboard,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyDevice {
    name: String,
    product_id: String,
    device_index: u8,
    feature_index: u8,
    host_count: u8,
    direct: bool,
    #[serde(default = "enabled_default")]
    enabled: bool,
    #[serde(default)]
    receiver_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyClipboard {
    #[serde(default)]
    enabled: bool,
    #[serde(default = "listen_address")]
    listen_address: String,
    #[serde(default = "port")]
    listen_port: u16,
    peer_host: String,
    #[serde(default = "port")]
    peer_port: u16,
    shared_key: String,
    #[serde(default = "transfer_limit")]
    max_transfer_megabytes: u32,
    #[serde(default)]
    received_files_directory: Option<PathBuf>,
}

fn full_range() -> [f64; 2] {
    [0.0, 1.0]
}

impl FlowConfig {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 2 {
            bail!("unsupported schemaVersion {}", self.schema_version);
        }
        if self.node_id.trim().is_empty() {
            bail!("nodeId is required");
        }
        if !(1..=3).contains(&self.nodes.len()) {
            bail!("nodes must contain from one to three computers");
        }
        let mut node_ids = HashSet::new();
        for node in &self.nodes {
            if node.id.trim().is_empty() || node.host.trim().is_empty() || node.port == 0 {
                bail!("every node requires id and host");
            }
            if !node_ids.insert(node.id.as_str()) {
                bail!("duplicate node id {}", node.id);
            }
        }
        if !node_ids.contains(self.node_id.as_str()) {
            bail!("nodeId {} is not present in nodes", self.node_id);
        }
        let key = base64::engine::general_purpose::STANDARD
            .decode(&self.network.shared_key)
            .context("sharedKey must be valid base64")?;
        if key.len() != 32 {
            bail!("sharedKey must contain exactly 32 bytes");
        }
        if self.network.listen_address.parse::<IpAddr>().is_err() {
            bail!("listenAddress must be an IPv4 or IPv6 address");
        }
        if self.network.listen_port == 0 {
            bail!("listenPort must be from 1 to 65535");
        }
        if !(100..=60_000).contains(&self.network.heartbeat_interval_ms)
            || self.network.peer_timeout_ms < self.network.heartbeat_interval_ms.saturating_mul(2)
            || self.network.peer_timeout_ms > 300_000
        {
            bail!(
                "heartbeatIntervalMs must be 100..60000 and peerTimeoutMs must be twice that value, up to 300000"
            );
        }
        let mut logical_ids = HashSet::new();
        let mut identities = HashSet::new();
        for device in &self.devices {
            if device.logical_id.trim().is_empty() || !logical_ids.insert(&device.logical_id) {
                bail!("device logicalId values must be non-empty and unique");
            }
            if device.host_count < 2 {
                bail!("invalid device mapping for {}", device.name);
            }
            for (node, binding) in &device.bindings {
                if !node_ids.contains(node.as_str()) {
                    bail!("{} references unknown node {node}", device.name);
                }
                let pid = binding
                    .product_id()
                    .with_context(|| format!("invalid productId for {}", device.name))?;
                if binding.feature_index == 0 || binding.host >= device.host_count {
                    bail!("invalid binding for {} on {node}", device.name);
                }
                let identity = (
                    node,
                    pid,
                    binding.device_index,
                    binding.direct,
                    binding.receiver_id.clone(),
                );
                if !identities.insert(identity) {
                    bail!("duplicate device binding for {} on {node}", device.name);
                }
            }
        }
        for (index, route) in self.routes.iter().enumerate() {
            for endpoint in [&route.from, &route.to] {
                if !node_ids.contains(endpoint.node.as_str()) || endpoint.display.trim().is_empty()
                {
                    bail!("route references an unknown node or empty display");
                }
                if endpoint.range[0] < 0.0
                    || endpoint.range[1] > 1.0
                    || endpoint.range[0] >= endpoint.range[1]
                {
                    bail!("route ranges must satisfy 0 <= start < end <= 1");
                }
            }
            if route.from.display != "virtual" || route.to.display != "virtual" {
                bail!("only the virtual display is currently supported in routes");
            }
            if route.from.node == route.to.node {
                bail!("routes must connect two different nodes");
            }
            for other in &self.routes[..index] {
                if route.from.node == other.from.node
                    && route.from.display == other.from.display
                    && route.from.edge == other.from.edge
                    && route.priority == other.priority
                    && route.from.range[0] < other.from.range[1]
                    && other.from.range[0] < route.from.range[1]
                {
                    bail!("overlapping routes from the same edge and priority are ambiguous");
                }
            }
        }
        if !(1..=1024).contains(&self.clipboard.max_transfer_megabytes) {
            bail!("maxTransferMegabytes must be from 1 to 1024");
        }
        Ok(())
    }
}

pub fn default_config_path() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = dirs::home_dir().map(|p| p.join("Library/Application Support"));
    #[cfg(target_os = "windows")]
    let base = dirs::config_dir();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let base = dirs::config_dir();
    Ok(base
        .context("cannot determine the user configuration directory")?
        .join("LogiFlowLite/config.json"))
}

pub fn default_log_paths() -> Result<(PathBuf, PathBuf)> {
    #[cfg(target_os = "macos")]
    let base = dirs::home_dir().map(|p| p.join("Library/Logs/LogiFlowLite"));
    #[cfg(target_os = "windows")]
    let base = dirs::data_local_dir().map(|p| p.join("LogiFlowLite/Logs"));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let base = dirs::data_local_dir().map(|p| p.join("LogiFlowLite/Logs"));
    let base = base.context("cannot determine the user log directory")?;
    Ok((base.join("app.log"), base.join("error.log")))
}

pub fn load(path: &Path) -> Result<FlowConfig> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("cannot inspect config {}", path.display()))?;
    if !metadata.file_type().is_file() {
        bail!("config must be a regular file");
    }
    validate_permissions(path)?;
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let config: FlowConfig = serde_json::from_slice(&bytes).context("invalid config JSON")?;
    config.validate()?;
    Ok(config)
}

pub fn migrate_v1(path: &Path, options: MigrationOptions) -> Result<FlowConfig> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("cannot inspect config {}", path.display()))?;
    if !metadata.file_type().is_file() {
        bail!("config must be a regular file");
    }
    validate_permissions(path)?;
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let legacy: LegacyConfig =
        serde_json::from_slice(&bytes).context("configuration is not valid schema 1 JSON")?;
    if legacy.schema_version.is_some_and(|version| version != 1) {
        bail!("migrate-v1 only accepts schemaVersion 1 or an omitted schemaVersion");
    }
    if options.node_id.trim().is_empty()
        || options.peer_node.trim().is_empty()
        || options.node_id == options.peer_node
    {
        bail!("node-id and peer-node must be distinct non-empty values");
    }

    let mut used_ids = HashSet::new();
    let mut devices = Vec::new();
    for device in legacy.devices {
        if options.local_host >= device.host_count || legacy.target_host >= device.host_count {
            bail!("host mapping is invalid for {}", device.name);
        }
        let base = logical_id(&device.name);
        let mut logical_id = base.clone();
        let mut suffix = 2;
        while !used_ids.insert(logical_id.clone()) {
            logical_id = format!("{base}-{suffix}");
            suffix += 1;
        }
        let binding = |host| DeviceBinding {
            host,
            product_id: device.product_id.clone(),
            device_index: device.device_index,
            feature_index: device.feature_index,
            direct: device.direct,
            receiver_id: device.receiver_id.clone(),
        };
        devices.push(FlowDeviceConfig {
            logical_id,
            kind: infer_kind(&device.name),
            name: device.name,
            host_count: device.host_count,
            enabled: device.enabled,
            bindings: [
                (options.node_id.clone(), binding(options.local_host)),
                (options.peer_node.clone(), binding(legacy.target_host)),
            ]
            .into_iter()
            .collect(),
        });
    }

    let config = FlowConfig {
        schema_version: 2,
        node_id: options.node_id.clone(),
        require_control: legacy.require_control,
        log_path: legacy.log_path,
        error_log_path: legacy.error_log_path,
        network: NetworkConfig {
            listen_address: legacy.clipboard.listen_address,
            listen_port: legacy.clipboard.listen_port,
            shared_key: legacy.clipboard.shared_key,
            heartbeat_interval_ms: heartbeat_interval(),
            peer_timeout_ms: peer_timeout(),
        },
        nodes: vec![
            NodeConfig {
                id: options.node_id.clone(),
                host: options.local_address,
                port: legacy.clipboard.listen_port,
                priority: options.priority,
            },
            NodeConfig {
                id: options.peer_node.clone(),
                host: legacy.clipboard.peer_host,
                port: legacy.clipboard.peer_port,
                priority: options.peer_priority,
            },
        ],
        devices,
        routes: vec![RouteConfig {
            from: RouteEndpoint {
                node: options.node_id,
                display: display_id(),
                edge: legacy.edge,
                range: full_range(),
            },
            to: RouteEndpoint {
                node: options.peer_node,
                display: display_id(),
                edge: opposite(legacy.edge),
                range: full_range(),
            },
            reverse_along_edge: false,
            priority: 0,
        }],
        clipboard: ClipboardConfig {
            enabled: legacy.clipboard.enabled,
            max_transfer_megabytes: legacy.clipboard.max_transfer_megabytes,
            received_files_directory: legacy.clipboard.received_files_directory,
        },
    };
    save(path, &config, true)?;
    Ok(config)
}

fn logical_id(name: &str) -> String {
    let value = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if value.is_empty() {
        "device".into()
    } else {
        value
    }
}

fn infer_kind(name: &str) -> DeviceKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("mouse") || lower.contains("master") {
        DeviceKind::Mouse
    } else if lower.contains("keyboard") || lower.contains("keys") || lower.contains("k370") {
        DeviceKind::Keyboard
    } else {
        DeviceKind::Other
    }
}

pub fn save(path: &Path, config: &FlowConfig, overwrite: bool) -> Result<()> {
    config.validate()?;
    if path.exists() && !overwrite {
        bail!("config already exists: {}", path.display());
    }
    let parent = path
        .parent()
        .filter(|value| !value.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_private_dir(parent)?;
    if path.exists() {
        let backup = PathBuf::from(format!("{}.bak", path.display()));
        fs::copy(path, &backup).context("cannot create config backup")?;
        secure_file(&backup)?;
    }
    let mut bytes = serde_json::to_vec_pretty(config)?;
    bytes.push(b'\n');
    let temp_path = parent.join(format!(".config-{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut temp = secure_create(&temp_path)?;
    temp.write_all(&bytes)?;
    temp.sync_all()?;
    atomic_replace(&temp_path, path)?;
    secure_file(path)?;
    Ok(())
}

fn secure_create(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

fn create_private_dir(path: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    let existed = path.exists();
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(target_os = "windows")]
    if !existed {
        secure_windows_path(path)?;
    }
    Ok(())
}

fn secure_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(target_os = "windows")]
    secure_windows_path(path)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn secure_windows_path(path: &Path) -> Result<()> {
    let domain = std::env::var("USERDOMAIN").context("USERDOMAIN is not set")?;
    let user = std::env::var("USERNAME").context("USERNAME is not set")?;
    let grant = format!(r"{domain}\{user}:(F)");
    let output = std::process::Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &grant, "SYSTEM:(F)"])
        .output()?;
    if !output.status.success() {
        bail!(
            "icacls could not secure {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn validate_permissions(path: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    let _ = path;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            bail!(
                "config permissions are too broad; run chmod 600 {}",
                path.display()
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
fn atomic_replace(source: &Path, target: &Path) -> Result<()> {
    fs::rename(source, target)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn atomic_replace(source: &Path, target: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn MoveFileExW(old: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let old: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let new: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), 0x1 | 0x8) } == 0 {
        bail!(
            "cannot atomically replace config: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

#[cfg(not(any(unix, target_os = "windows")))]
fn atomic_replace(source: &Path, target: &Path) -> Result<()> {
    fs::rename(source, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn config() -> FlowConfig {
        FlowConfig {
            schema_version: 2,
            node_id: "a".into(),
            require_control: true,
            log_path: None,
            error_log_path: None,
            network: NetworkConfig {
                listen_address: "127.0.0.1".into(),
                listen_port: 45_831,
                shared_key: base64::engine::general_purpose::STANDARD.encode([7u8; 32]),
                heartbeat_interval_ms: 500,
                peer_timeout_ms: 3_000,
            },
            nodes: vec![NodeConfig {
                id: "a".into(),
                host: "127.0.0.1".into(),
                port: 45_831,
                priority: 1,
            }],
            devices: vec![],
            routes: vec![],
            clipboard: ClipboardConfig {
                enabled: false,
                max_transfer_megabytes: 256,
                received_files_directory: None,
            },
        }
    }

    #[test]
    fn legacy_config_is_rejected() {
        let json = r#"{"edge":"left","targetHost":0,"devices":[]}"#;
        assert!(serde_json::from_str::<FlowConfig>(json).is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let mut value = serde_json::to_value(config()).unwrap();
        value["typo"] = true.into();
        let json = serde_json::to_string(&value).unwrap();
        assert!(serde_json::from_str::<FlowConfig>(&json).is_err());
    }

    #[test]
    fn disjoint_equal_priority_routes_are_valid() {
        let mut cfg = config();
        cfg.nodes.push(NodeConfig {
            id: "b".into(),
            host: "b".into(),
            port: 45_831,
            priority: 0,
        });
        for range in [[0.0, 0.5], [0.5, 1.0]] {
            cfg.routes.push(RouteConfig {
                from: RouteEndpoint {
                    node: "a".into(),
                    display: "virtual".into(),
                    edge: Edge::Right,
                    range,
                },
                to: RouteEndpoint {
                    node: "b".into(),
                    display: "virtual".into(),
                    edge: Edge::Left,
                    range,
                },
                reverse_along_edge: false,
                priority: 1,
            });
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn overlapping_equal_priority_routes_are_rejected() {
        let mut cfg = config();
        cfg.nodes.push(NodeConfig {
            id: "b".into(),
            host: "b".into(),
            port: 45_831,
            priority: 0,
        });
        for range in [[0.0, 0.6], [0.5, 1.0]] {
            cfg.routes.push(RouteConfig {
                from: RouteEndpoint {
                    node: "a".into(),
                    display: "virtual".into(),
                    edge: Edge::Right,
                    range,
                },
                to: RouteEndpoint {
                    node: "b".into(),
                    display: "virtual".into(),
                    edge: Edge::Left,
                    range: [0.0, 1.0],
                },
                reverse_along_edge: false,
                priority: 1,
            });
        }
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn schema_one_migration_preserves_secret_and_builds_bindings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.json");
        let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        let legacy = serde_json::json!({
            "schemaVersion": 1,
            "edge": "left",
            "targetHost": 0,
            "devices": [{
                "name": "MX Master",
                "productId": "C52B",
                "deviceIndex": 1,
                "featureIndex": 9,
                "hostCount": 3,
                "direct": false
            }],
            "clipboard": {
                "enabled": true,
                "peerHost": "peer.local",
                "sharedKey": key
            }
        });
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let migrated = migrate_v1(
            &path,
            MigrationOptions {
                node_id: "mac".into(),
                local_address: "mac.local".into(),
                local_host: 1,
                priority: 2,
                peer_node: "win".into(),
                peer_priority: 1,
            },
        )
        .unwrap();
        assert_eq!(migrated.schema_version, 2);
        assert_eq!(migrated.devices[0].bindings["mac"].host, 1);
        assert_eq!(migrated.devices[0].bindings["win"].host, 0);
        assert_eq!(migrated.routes[0].to.edge, Edge::Right);
        assert_eq!(migrated.network.shared_key, key);
        assert!(PathBuf::from(format!("{}.bak", path.display())).is_file());
    }
}
