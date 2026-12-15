use crate::config::{FlowConfig, NodeConfig, RouteConfig};
use crate::{CursorSample, Edge, at_edge, map_range, relative_along};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const PROTOCOL_VERSION: u16 = 2;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnershipToken {
    pub counter: u64,
    pub node_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CursorHandoff {
    pub edge: Edge,
    pub relative_along_edge: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ControlMessage {
    Heartbeat {
        incarnation: Uuid,
        token: OwnershipToken,
        recent_owners: Vec<String>,
        confirmed_devices: Vec<String>,
    },
    Handoff {
        token: OwnershipToken,
        source: String,
        target: String,
        cursor: Option<CursorHandoff>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedClusterState {
    pub token: OwnershipToken,
    #[serde(default)]
    pub recent_owners: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_cursor: Option<CursorHandoff>,
}

#[derive(Clone, Debug)]
pub struct RouteMatch {
    pub target_node: String,
    pub target_edge: Edge,
    pub target_along: f64,
}

pub struct ClusterState {
    local_node: String,
    nodes: Vec<NodeConfig>,
    timeout: Duration,
    incarnation: Uuid,
    persisted: PersistedClusterState,
    last_seen: HashMap<String, Instant>,
    confirmed: HashMap<String, BTreeSet<String>>,
    device_ids: BTreeSet<String>,
}

impl ClusterState {
    pub fn new(config: &FlowConfig, persisted: Option<PersistedClusterState>) -> Self {
        let configured_nodes: BTreeSet<_> =
            config.nodes.iter().map(|node| node.id.as_str()).collect();
        let initial_owner = config
            .nodes
            .iter()
            .max_by_key(|node| (node.priority, node.id.as_str()))
            .map(|node| node.id.clone())
            .unwrap_or_else(|| config.node_id.clone());
        let initial = persisted
            .filter(|state| configured_nodes.contains(state.token.node_id.as_str()))
            .unwrap_or_else(|| PersistedClusterState {
                token: OwnershipToken {
                    counter: 0,
                    node_id: initial_owner,
                },
                recent_owners: Vec::new(),
                pending_cursor: None,
            });
        Self {
            local_node: config.node_id.clone(),
            nodes: config.nodes.clone(),
            timeout: Duration::from_millis(config.network.peer_timeout_ms),
            incarnation: Uuid::new_v4(),
            persisted: initial,
            last_seen: HashMap::new(),
            confirmed: HashMap::new(),
            device_ids: config
                .devices
                .iter()
                .map(|device| device.logical_id.clone())
                .collect(),
        }
    }

    pub fn token(&self) -> &OwnershipToken {
        &self.persisted.token
    }

    pub fn owner(&self) -> &str {
        &self.persisted.token.node_id
    }

    pub fn is_owner(&self) -> bool {
        self.owner() == self.local_node
    }

    pub fn recent_owners(&self) -> &[String] {
        &self.persisted.recent_owners
    }

    pub fn heartbeat(&self, confirmed_devices: Vec<String>) -> ControlMessage {
        ControlMessage::Heartbeat {
            incarnation: self.incarnation,
            token: self.persisted.token.clone(),
            recent_owners: self.persisted.recent_owners.clone(),
            confirmed_devices,
        }
    }

    pub fn claim(&mut self, target: &str, cursor: Option<CursorHandoff>) -> ControlMessage {
        let old_owner = self.owner().to_owned();
        if old_owner != target {
            self.persisted
                .recent_owners
                .retain(|value| value != &old_owner);
            self.persisted.recent_owners.push(old_owner);
            if self.persisted.recent_owners.len() > 3 {
                self.persisted.recent_owners.remove(0);
            }
        }
        self.persisted.token.counter += 1;
        self.persisted.token.node_id = target.to_owned();
        self.confirmed.remove(target);
        self.persisted.pending_cursor = (target == self.local_node)
            .then(|| cursor.clone())
            .flatten();
        ControlMessage::Handoff {
            token: self.persisted.token.clone(),
            source: self.local_node.clone(),
            target: target.to_owned(),
            cursor,
        }
    }

    pub fn accept(&mut self, source: &str, message: ControlMessage, now: Instant) -> Result<bool> {
        if source == self.local_node || !self.nodes.iter().any(|node| node.id == source) {
            bail!("message source is not a configured peer");
        }
        match message {
            ControlMessage::Heartbeat {
                token,
                recent_owners,
                confirmed_devices,
                ..
            } => {
                self.validate_token(&token)?;
                self.last_seen.insert(source.to_owned(), now);
                let changed = token > self.persisted.token;
                self.adopt(token.clone(), recent_owners);
                if token == self.persisted.token {
                    self.confirmed
                        .insert(source.to_owned(), self.filter_devices(confirmed_devices));
                }
                Ok(changed)
            }
            ControlMessage::Handoff {
                token,
                source: claimed_source,
                target,
                cursor,
            } => {
                if claimed_source != source || token.node_id != target {
                    bail!("invalid handoff source or target");
                }
                self.validate_token(&token)?;
                self.last_seen.insert(source.to_owned(), now);
                let changed = token > self.persisted.token;
                if changed {
                    self.adopt(token, self.persisted.recent_owners.clone());
                    self.confirmed.remove(&target);
                    self.persisted.pending_cursor =
                        (target == self.local_node).then_some(cursor).flatten();
                }
                Ok(changed)
            }
        }
    }

    fn adopt(&mut self, token: OwnershipToken, recent_owners: Vec<String>) {
        if token >= self.persisted.token {
            if token > self.persisted.token {
                self.persisted.pending_cursor = None;
            }
            self.persisted.token = token;
            let mut filtered = Vec::new();
            for owner in recent_owners {
                if self.nodes.iter().any(|node| node.id == owner) && !filtered.contains(&owner) {
                    filtered.push(owner);
                }
            }
            if filtered.len() > 3 {
                filtered.drain(..filtered.len() - 3);
            }
            self.persisted.recent_owners = filtered;
        }
    }

    fn validate_token(&self, token: &OwnershipToken) -> Result<()> {
        if !self.nodes.iter().any(|node| node.id == token.node_id) {
            bail!("ownership token references an unknown node");
        }
        Ok(())
    }

    fn filter_devices(&self, devices: Vec<String>) -> BTreeSet<String> {
        devices
            .into_iter()
            .filter(|device| self.device_ids.contains(device))
            .collect()
    }

    pub fn confirmed_by_owner(&self) -> BTreeSet<String> {
        self.confirmed
            .get(self.owner())
            .cloned()
            .unwrap_or_default()
    }

    pub fn pending_cursor_for_local_owner(&self) -> Option<CursorHandoff> {
        self.is_owner()
            .then(|| self.persisted.pending_cursor.clone())
            .flatten()
    }

    pub fn clear_pending_cursor(&mut self) {
        self.persisted.pending_cursor = None;
    }

    pub fn failover_candidate(&self, now: Instant) -> Option<String> {
        if self.is_owner() || !self.owner_is_missing(now) {
            return None;
        }
        let alive: BTreeSet<_> = self
            .nodes
            .iter()
            .filter(|node| node.id == self.local_node || self.is_alive(&node.id, now))
            .map(|node| node.id.clone())
            .collect();
        if let Some(recent) = self
            .persisted
            .recent_owners
            .iter()
            .rev()
            .find(|node| alive.contains(*node))
        {
            return Some(recent.clone());
        }
        self.nodes
            .iter()
            .filter(|node| alive.contains(&node.id))
            .max_by_key(|node| (node.priority, node.id.as_str()))
            .map(|node| node.id.clone())
    }

    pub fn shutdown_candidate(&self, now: Instant) -> Option<String> {
        if !self.is_owner() {
            return None;
        }
        let alive: BTreeSet<_> = self
            .nodes
            .iter()
            .filter(|node| node.id != self.local_node && self.is_alive(&node.id, now))
            .map(|node| node.id.clone())
            .collect();
        if let Some(recent) = self
            .persisted
            .recent_owners
            .iter()
            .rev()
            .find(|node| alive.contains(*node))
        {
            return Some(recent.clone());
        }
        self.nodes
            .iter()
            .filter(|node| alive.contains(&node.id))
            .max_by_key(|node| (node.priority, node.id.as_str()))
            .map(|node| node.id.clone())
    }

    fn owner_is_missing(&self, now: Instant) -> bool {
        self.owner() != self.local_node && !self.is_alive(self.owner(), now)
    }

    fn is_alive(&self, node: &str, now: Instant) -> bool {
        self.last_seen
            .get(node)
            .is_some_and(|seen| now.duration_since(*seen) <= self.timeout)
    }

    pub fn persisted(&self) -> PersistedClusterState {
        self.persisted.clone()
    }
}

pub fn match_route(config: &FlowConfig, sample: CursorSample) -> Option<RouteMatch> {
    config
        .routes
        .iter()
        .filter(|route| route.from.node == config.node_id && route.from.display == "virtual")
        .filter(|route| at_edge(route.from.edge, sample))
        .filter_map(|route| route_match(route, sample))
        .max_by_key(|(priority, _)| *priority)
        .map(|(_, value)| value)
}

fn route_match(route: &RouteConfig, sample: CursorSample) -> Option<(i32, RouteMatch)> {
    let along = relative_along(route.from.edge, sample);
    if along < route.from.range[0] || along > route.from.range[1] {
        return None;
    }
    Some((
        route.priority,
        RouteMatch {
            target_node: route.to.node.clone(),
            target_edge: route.to.edge,
            target_along: map_range(
                along,
                route.from.range,
                route.to.range,
                route.reverse_along_edge,
            ),
        },
    ))
}

pub fn state_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cluster-state.json")
}

pub fn load_state(path: &Path) -> Result<Option<PersistedClusterState>> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
}

pub fn save_state(path: &Path, state: &PersistedClusterState) -> Result<()> {
    let parent = path.parent().context("cluster state has no parent")?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".cluster-state-{}.tmp", Uuid::new_v4().simple()));
    let bytes = serde_json::to_vec_pretty(state)?;
    fs::write(&temp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
    }
    replace_state_file(&temp, path)?;
    Ok(())
}

#[cfg(unix)]
fn replace_state_file(source: &Path, target: &Path) -> Result<()> {
    fs::rename(source, target)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn replace_state_file(source: &Path, target: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn MoveFileExW(old: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let old: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let new: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), 0x1 | 0x8) } == 0 {
        bail!(
            "cannot replace cluster state: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

#[cfg(not(any(unix, target_os = "windows")))]
fn replace_state_file(source: &Path, target: &Path) -> Result<()> {
    fs::rename(source, target)?;
    Ok(())
}

pub fn supported_device_ids(config: &FlowConfig, node: &str) -> BTreeSet<String> {
    config
        .devices
        .iter()
        .filter(|device| device.enabled && device.bindings.contains_key(node))
        .map(|device| device.logical_id.clone())
        .collect()
}

pub fn node_map(config: &FlowConfig) -> BTreeMap<String, NodeConfig> {
    config
        .nodes
        .iter()
        .cloned()
        .map(|node| (node.id.clone(), node))
        .collect()
}

pub fn validate_peer(source: &str, config: &FlowConfig) -> Result<()> {
    if source == config.node_id || !config.nodes.iter().any(|node| node.id == source) {
        bail!("message source is not a configured peer");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;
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
                listen_port: 45831,
                shared_key: base64::engine::general_purpose::STANDARD.encode([7u8; 32]),
                heartbeat_interval_ms: 500,
                peer_timeout_ms: 3_000,
            },
            nodes: vec![
                NodeConfig {
                    id: "a".into(),
                    host: "a".into(),
                    port: 1,
                    priority: 1,
                },
                NodeConfig {
                    id: "b".into(),
                    host: "b".into(),
                    port: 1,
                    priority: 2,
                },
                NodeConfig {
                    id: "c".into(),
                    host: "c".into(),
                    port: 1,
                    priority: 3,
                },
            ],
            devices: vec![],
            routes: vec![RouteConfig {
                from: RouteEndpoint {
                    node: "a".into(),
                    display: "virtual".into(),
                    edge: Edge::Bottom,
                    range: [0.25, 0.75],
                },
                to: RouteEndpoint {
                    node: "b".into(),
                    display: "virtual".into(),
                    edge: Edge::Top,
                    range: [0.0, 1.0],
                },
                reverse_along_edge: false,
                priority: 1,
            }],
            clipboard: ClipboardConfig {
                enabled: true,
                max_transfer_megabytes: 1,
                received_files_directory: None,
            },
        }
    }

    #[test]
    fn bottom_route_maps_horizontal_position() {
        let sample = CursorSample {
            x: 50.0,
            y: 99.0,
            left: 0.0,
            right: 100.0,
            top: 0.0,
            bottom: 100.0,
            control_down: true,
        };
        let route = match_route(&config(), sample).unwrap();
        assert_eq!(route.target_node, "b");
        assert_eq!(route.target_edge, Edge::Top);
        assert_eq!(route.target_along, 0.5);
    }

    #[test]
    fn recent_owner_wins_failover() {
        let cfg = config();
        let mut state = ClusterState::new(&cfg, None);
        state.claim("b", None);
        state.claim("c", None);
        let now = Instant::now();
        state.last_seen.insert("b".into(), now);
        assert_eq!(state.failover_candidate(now), Some("b".into()));
    }

    #[test]
    fn forged_handoff_is_rejected() {
        let cfg = config();
        let mut state = ClusterState::new(&cfg, None);
        let message = ControlMessage::Handoff {
            token: OwnershipToken {
                counter: 2,
                node_id: "b".into(),
            },
            source: "c".into(),
            target: "b".into(),
            cursor: None,
        };
        assert!(state.accept("b", message, Instant::now()).is_err());
    }

    #[test]
    fn initial_owner_is_consistent_across_nodes() {
        let mut cfg = config();
        for local in ["a", "b", "c"] {
            cfg.node_id = local.into();
            assert_eq!(ClusterState::new(&cfg, None).owner(), "c");
        }
    }

    #[test]
    fn pending_cursor_survives_target_restart_until_cleared() {
        let mut cfg = config();
        cfg.node_id = "b".into();
        let mut state = ClusterState::new(&cfg, None);
        let cursor = CursorHandoff {
            edge: Edge::Left,
            relative_along_edge: 0.25,
        };
        let message = ControlMessage::Handoff {
            token: OwnershipToken {
                counter: 1,
                node_id: "b".into(),
            },
            source: "a".into(),
            target: "b".into(),
            cursor: Some(cursor),
        };
        state.accept("a", message, Instant::now()).unwrap();
        let restored = ClusterState::new(&cfg, Some(state.persisted()));
        assert_eq!(
            restored
                .pending_cursor_for_local_owner()
                .unwrap()
                .relative_along_edge,
            0.25
        );
    }

    #[test]
    fn recovered_node_keeps_newer_remote_owner() {
        let cfg = config();
        let persisted = PersistedClusterState {
            token: OwnershipToken {
                counter: 7,
                node_id: "b".into(),
            },
            recent_owners: vec!["a".into()],
            pending_cursor: None,
        };
        let state = ClusterState::new(&cfg, Some(persisted));
        assert_eq!(state.owner(), "b");
        assert!(!state.is_owner());
    }

    #[test]
    fn stale_heartbeat_does_not_replace_current_owner_confirmation() {
        let mut cfg = config();
        cfg.devices.push(FlowDeviceConfig {
            logical_id: "mouse".into(),
            kind: DeviceKind::Mouse,
            name: "Mouse".into(),
            host_count: 3,
            enabled: true,
            bindings: BTreeMap::new(),
        });
        let mut state = ClusterState::new(&cfg, None);
        let now = Instant::now();
        state
            .accept(
                "b",
                ControlMessage::Heartbeat {
                    incarnation: Uuid::new_v4(),
                    token: OwnershipToken {
                        counter: 1,
                        node_id: "b".into(),
                    },
                    recent_owners: vec!["c".into()],
                    confirmed_devices: vec!["mouse".into()],
                },
                now,
            )
            .unwrap();
        state
            .accept(
                "b",
                ControlMessage::Heartbeat {
                    incarnation: Uuid::new_v4(),
                    token: OwnershipToken {
                        counter: 0,
                        node_id: "c".into(),
                    },
                    recent_owners: vec![],
                    confirmed_devices: vec![],
                },
                now,
            )
            .unwrap();
        assert!(state.confirmed_by_owner().contains("mouse"));
    }
}
