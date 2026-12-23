use crate::clipboard::{self, ClipboardContent, ClipboardContentType};
use crate::cluster::{ControlMessage, PROTOCOL_VERSION, validate_peer};
use crate::config::{ClipboardConfig, FlowConfig, NetworkConfig, NodeConfig};
use crate::logging;
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use anyhow::{Context, Result, bail};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const METADATA_ALLOWANCE: usize = 64 * 1024;
const MESSAGE_LIFETIME_MS: i64 = 5 * 60 * 1000;
const MAX_CLOCK_SKEW_MS: i64 = 30 * 1000;
const MAX_CONNECTIONS: usize = 8;
const REPLAY_CACHE_SIZE: usize = 4096;

#[derive(Clone)]
pub struct ClipboardBridge {
    node_id: String,
    nodes: Vec<NodeConfig>,
    network: NetworkConfig,
    clipboard: ClipboardConfig,
    config: FlowConfig,
    key: [u8; 32],
    max_content: usize,
    replay: Arc<Mutex<ReplayCache>>,
    write_lock: Arc<Mutex<()>>,
    pending_clipboard: Arc<Mutex<Option<PendingClipboard>>>,
}

#[derive(Clone, Debug)]
pub struct IncomingControl {
    pub source: String,
    pub message: ControlMessage,
}

#[derive(Default)]
struct ReplayCache {
    order: VecDeque<Uuid>,
    ids: HashSet<Uuid>,
}

#[derive(Clone)]
struct PendingClipboard {
    id: Uuid,
    source: String,
    content: ClipboardContent,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireHeader {
    protocol_version: u16,
    id: Uuid,
    sent_at: i64,
    source_node: String,
    message: MessageMetadata,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum MessageMetadata {
    Clipboard {
        content_type: String,
        name: String,
        data_length: u64,
    },
    Control {
        value: ControlMessage,
    },
}

#[derive(Debug)]
enum DecodedPayload {
    Clipboard(ClipboardContent),
    Control(ControlMessage),
}

#[derive(Debug)]
struct Decoded {
    id: Uuid,
    source: String,
    payload: DecodedPayload,
}

impl ClipboardBridge {
    pub fn new(config: &FlowConfig) -> Result<Self> {
        let raw = base64::engine::general_purpose::STANDARD.decode(&config.network.shared_key)?;
        let key: [u8; 32] = raw
            .try_into()
            .map_err(|_| anyhow::anyhow!("sharedKey must contain 32 bytes"))?;
        let max_content = usize::try_from(config.clipboard.max_transfer_megabytes)? * 1024 * 1024;
        Ok(Self {
            node_id: config.node_id.clone(),
            nodes: config.nodes.clone(),
            network: config.network.clone(),
            clipboard: config.clipboard.clone(),
            config: config.clone(),
            key,
            max_content,
            replay: Default::default(),
            write_lock: Default::default(),
            pending_clipboard: Default::default(),
        })
    }

    pub fn start(
        &self,
        stop: Arc<AtomicBool>,
        control: Option<mpsc::Sender<IncomingControl>>,
    ) -> Result<thread::JoinHandle<()>> {
        let address = format!(
            "{}:{}",
            self.network.listen_address, self.network.listen_port
        );
        let listener = TcpListener::bind(&address)
            .with_context(|| format!("cannot bind LogiFlowLite listener {address}"))?;
        listener.set_nonblocking(true)?;
        logging::info(format!(
            "mesh listening on {address}; node={}; peers={}; limit={} MB",
            self.node_id,
            self.nodes.len().saturating_sub(1),
            self.clipboard.max_transfer_megabytes
        ));
        let writer = self.clone();
        let writer_stop = stop.clone();
        thread::spawn(move || writer.clipboard_writer(writer_stop));
        let bridge = self.clone();
        Ok(thread::spawn(move || {
            bridge.listen(listener, stop, control)
        }))
    }

    fn listen(
        self,
        listener: TcpListener,
        stop: Arc<AtomicBool>,
        control: Option<mpsc::Sender<IncomingControl>>,
    ) {
        let permits = Arc::new((Mutex::new(0usize), Condvar::new()));
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let (count, _) = &*permits;
                    let mut active = count.lock().unwrap();
                    if *active >= MAX_CONNECTIONS {
                        drop(stream);
                        continue;
                    }
                    *active += 1;
                    drop(active);
                    let bridge = self.clone();
                    let permits = permits.clone();
                    let control = control.clone();
                    thread::spawn(move || {
                        if let Err(error) = bridge.receive(stream, control.as_ref()) {
                            logging::error(format!("mesh receive failed: {error:#}"));
                        }
                        let (count, wake) = &*permits;
                        *count.lock().unwrap() -= 1;
                        wake.notify_one();
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50))
                }
                Err(error) => {
                    logging::error(format!("mesh listener failed: {error}"));
                    break;
                }
            }
        }
    }

    pub fn send_current_to(&self, target: &str) -> Result<bool> {
        if !self.clipboard.enabled {
            return Ok(false);
        }
        let Some(content) = clipboard::read(self.max_content as u64)? else {
            return Ok(false);
        };
        self.send_content(target, content)
    }

    #[cfg(target_os = "macos")]
    pub fn send_selected_to(&self, target: &str) -> Result<bool> {
        if !self.clipboard.enabled
            || !self
                .nodes
                .iter()
                .any(|n| n.id == target && target != self.node_id)
        {
            bail!("clipboard disabled or invalid destination");
        }
        let Some(content) = clipboard::choose_files(target, self.max_content as u64)? else {
            return Ok(false);
        };
        self.send_content(target, content)
    }

    fn send_content(&self, target: &str, content: ClipboardContent) -> Result<bool> {
        let frame = self.encode_clipboard(&content)?;
        self.send_frame(target, &frame, Duration::from_secs(10))
            .context("clipboard network send failed")?;
        logging::info(format!(
            "clipboard {} sent to {target} ({} bytes)",
            content.kind_name().to_lowercase(),
            content.data.len()
        ));
        Ok(true)
    }

    pub fn send_control(&self, target: &str, message: &ControlMessage) -> Result<()> {
        let frame = self.encode_control(message)?;
        self.send_frame(target, &frame, Duration::from_millis(300))
    }

    pub fn broadcast_control(&self, message: &ControlMessage) {
        for node in self.nodes.iter().filter(|node| node.id != self.node_id) {
            if let Err(error) = self.send_control(&node.id, message) {
                logging::error(format!("control send to {} failed: {error:#}", node.id));
            }
        }
    }

    fn send_frame(&self, target: &str, frame: &[u8], timeout: Duration) -> Result<()> {
        let node = self
            .nodes
            .iter()
            .find(|node| node.id == target)
            .with_context(|| format!("unknown target node {target}"))?;
        let address = (node.host.as_str(), node.port)
            .to_socket_addrs()?
            .next()
            .with_context(|| format!("node {} did not resolve", node.id))?;
        let connect_timeout = timeout.min(Duration::from_secs(2));
        let mut stream = TcpStream::connect_timeout(&address, connect_timeout)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(frame)?;
        Ok(())
    }

    fn receive(
        &self,
        mut stream: TcpStream,
        control: Option<&mpsc::Sender<IncomingControl>>,
    ) -> Result<()> {
        stream.set_nonblocking(false)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut prefix = [0u8; 4];
        read_exact_until(&mut stream, &mut prefix, deadline)?;
        let length = u32::from_be_bytes(prefix) as usize;
        let max_frame = self.max_content + METADATA_ALLOWANCE + 28;
        if !(28..=max_frame).contains(&length) {
            bail!("invalid encrypted frame length");
        }
        let mut body = vec![0u8; length];
        read_exact_until(&mut stream, &mut body, deadline)?;
        let decoded = self.decode_body(&body)?;
        validate_peer(&decoded.source, &self.config)?;
        if !self.remember(decoded.id) {
            bail!("replayed message");
        }
        match decoded.payload {
            DecodedPayload::Clipboard(content) => {
                if !self.clipboard.enabled {
                    bail!("clipboard is disabled");
                }
                let kind = content.kind_name().to_lowercase();
                let length = content.data.len();
                *self.pending_clipboard.lock().unwrap() = Some(PendingClipboard {
                    id: decoded.id,
                    source: decoded.source.clone(),
                    content,
                });
                logging::info(format!(
                    "clipboard {kind} queued from {} ({length} bytes)",
                    decoded.source
                ));
            }
            DecodedPayload::Control(message) => {
                control
                    .context("control receiver is not running")?
                    .send(IncomingControl {
                        source: decoded.source,
                        message,
                    })?;
            }
        }
        Ok(())
    }

    fn clipboard_writer(&self, stop: Arc<AtomicBool>) {
        let mut attempt = 0usize;
        while !stop.load(Ordering::Relaxed) {
            let pending = self.pending_clipboard.lock().unwrap().clone();
            let Some(pending) = pending else {
                attempt = 0;
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let result = {
                let _write = self.write_lock.lock().unwrap();
                clipboard::write(&pending.content, &self.clipboard, self.max_content as u64)
            };
            match result {
                Ok(()) => {
                    let mut queued = self.pending_clipboard.lock().unwrap();
                    if queued.as_ref().is_some_and(|value| value.id == pending.id) {
                        *queued = None;
                    }
                    logging::info(format!(
                        "clipboard {} received from {} ({} bytes)",
                        pending.content.kind_name().to_lowercase(),
                        pending.source,
                        pending.content.data.len()
                    ));
                    attempt = 0;
                }
                Err(error) => {
                    if attempt == 0 || attempt.is_power_of_two() {
                        logging::error(format!(
                            "clipboard write deferred for {}: {error:#}",
                            pending.source
                        ));
                    }
                    let shift = attempt.min(5) as u32;
                    let delay = Duration::from_millis((500u64 << shift).min(30_000));
                    attempt = attempt.saturating_add(1);
                    thread::sleep(delay);
                }
            }
        }
    }

    pub fn encode_clipboard(&self, content: &ClipboardContent) -> Result<Vec<u8>> {
        if content.data.len() > self.max_content {
            bail!("clipboard content exceeds the transfer limit");
        }
        self.encode(
            MessageMetadata::Clipboard {
                content_type: content.kind_name().into(),
                name: content.name.clone(),
                data_length: content.data.len() as u64,
            },
            &content.data,
        )
    }

    pub fn encode_control(&self, message: &ControlMessage) -> Result<Vec<u8>> {
        self.encode(
            MessageMetadata::Control {
                value: message.clone(),
            },
            &[],
        )
    }

    fn encode(&self, message: MessageMetadata, data: &[u8]) -> Result<Vec<u8>> {
        let header = WireHeader {
            protocol_version: PROTOCOL_VERSION,
            id: Uuid::new_v4(),
            sent_at: now_ms(),
            source_node: self.node_id.clone(),
            message,
        };
        let metadata = serde_json::to_vec(&header)?;
        if metadata.len() > METADATA_ALLOWANCE {
            bail!("message metadata is too large");
        }
        let mut plaintext = Vec::with_capacity(4 + metadata.len() + data.len());
        plaintext.extend_from_slice(&(metadata.len() as u32).to_be_bytes());
        plaintext.extend_from_slice(&metadata);
        plaintext.extend_from_slice(data);
        self.encrypt(&plaintext)
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let cipher = Aes256Gcm::new_from_slice(&self.key).unwrap();
        let mut nonce = [0u8; 12];
        rand::rng().fill_bytes(&mut nonce);
        let mut ciphertext = plaintext.to_vec();
        let tag = cipher
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), b"", &mut ciphertext)
            .map_err(|_| anyhow::anyhow!("message encryption failed"))?;
        let length = nonce.len() + tag.len() + ciphertext.len();
        let mut frame = Vec::with_capacity(4 + length);
        frame.extend_from_slice(&(length as u32).to_be_bytes());
        frame.extend_from_slice(&nonce);
        frame.extend_from_slice(&tag);
        frame.extend_from_slice(&ciphertext);
        Ok(frame)
    }

    fn decode_body(&self, body: &[u8]) -> Result<Decoded> {
        if body.len() < 28 {
            bail!("encrypted frame is truncated");
        }
        let cipher = Aes256Gcm::new_from_slice(&self.key).unwrap();
        let mut plaintext = body[28..].to_vec();
        cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&body[..12]),
                b"",
                &mut plaintext,
                Tag::from_slice(&body[12..28]),
            )
            .map_err(|_| anyhow::anyhow!("message authentication failed"))?;
        if plaintext.len() < 4 {
            bail!("message payload is truncated");
        }
        let metadata_len = u32::from_be_bytes(plaintext[..4].try_into().unwrap()) as usize;
        if metadata_len == 0
            || metadata_len > METADATA_ALLOWANCE
            || metadata_len > plaintext.len() - 4
        {
            bail!("invalid message metadata length");
        }
        let header: WireHeader = serde_json::from_slice(&plaintext[4..4 + metadata_len])?;
        if header.protocol_version != PROTOCOL_VERSION {
            bail!("unsupported protocol version {}", header.protocol_version);
        }
        let now = now_ms();
        if header.sent_at > now.saturating_add(MAX_CLOCK_SKEW_MS) {
            bail!("message timestamp is too far in the future");
        }
        if now.saturating_sub(header.sent_at) > MESSAGE_LIFETIME_MS {
            bail!("expired message");
        }
        let data = plaintext[4 + metadata_len..].to_vec();
        let payload = match header.message {
            MessageMetadata::Clipboard {
                content_type,
                name,
                data_length,
            } => {
                if data_length as usize != data.len() || data.len() > self.max_content {
                    bail!("invalid clipboard content length");
                }
                DecodedPayload::Clipboard(ClipboardContent {
                    kind: ClipboardContentType::parse(&content_type)?,
                    name,
                    data,
                })
            }
            MessageMetadata::Control { value } => {
                if !data.is_empty() {
                    bail!("control messages cannot contain a binary payload");
                }
                DecodedPayload::Control(value)
            }
        };
        Ok(Decoded {
            id: header.id,
            source: header.source_node,
            payload,
        })
    }

    fn remember(&self, id: Uuid) -> bool {
        let mut replay = self.replay.lock().unwrap();
        if !replay.ids.insert(id) {
            return false;
        }
        replay.order.push_back(id);
        if replay.order.len() > REPLAY_CACHE_SIZE
            && let Some(old) = replay.order.pop_front()
        {
            replay.ids.remove(&old);
        }
        true
    }
}

fn read_exact_until(
    stream: &mut TcpStream,
    mut buffer: &mut [u8],
    deadline: Instant,
) -> Result<()> {
    while !buffer.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("mesh frame receive timed out")?;
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(buffer) {
            Ok(0) => bail!("mesh connection closed before frame completed"),
            Ok(count) => buffer = &mut buffer[count..],
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                bail!("mesh frame receive timed out")
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::OwnershipToken;
    use crate::config::*;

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
                    host: "localhost".into(),
                    port: 45831,
                    priority: 1,
                },
                NodeConfig {
                    id: "b".into(),
                    host: "localhost".into(),
                    port: 45832,
                    priority: 2,
                },
            ],
            devices: vec![],
            routes: vec![],
            clipboard: ClipboardConfig {
                enabled: true,
                max_transfer_megabytes: 1,
                received_files_directory: None,
            },
        }
    }

    #[test]
    fn file_transfer_over_loopback_preserves_contents() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("测试 document.txt");
        std::fs::write(&file, "example").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut cfg = config();
        cfg.nodes[1].host = "127.0.0.1".into();
        cfg.nodes[1].port = listener.local_addr().unwrap().port();
        let sender = ClipboardBridge::new(&cfg).unwrap();
        cfg.node_id = "b".into();
        let receiver = ClipboardBridge::new(&cfg).unwrap();
        let content = ClipboardContent {
            kind: ClipboardContentType::Files,
            name: "测试 document.txt".into(),
            data: crate::archive::create(&[file], 1024).unwrap(),
        };
        sender.send_content("b", content).unwrap();
        receiver
            .receive(listener.accept().unwrap().0, None)
            .unwrap();
        let received = receiver.pending_clipboard.lock().unwrap().take().unwrap();
        assert_eq!(received.content.kind, ClipboardContentType::Files);
        let paths = crate::archive::extract(&received.content.data, dir.path(), 1024).unwrap();
        assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "example");
    }

    #[test]
    fn encrypted_clipboard_frame_round_trips() {
        let bridge = ClipboardBridge::new(&config()).unwrap();
        let content = ClipboardContent::text("héllo");
        let frame = bridge.encode_clipboard(&content).unwrap();
        let decoded = bridge.decode_body(&frame[4..]).unwrap();
        assert!(
            matches!(decoded.payload, DecodedPayload::Clipboard(value) if value.data == content.data)
        );
    }

    #[test]
    fn encrypted_control_frame_round_trips() {
        let bridge = ClipboardBridge::new(&config()).unwrap();
        let value = ControlMessage::Handoff {
            token: OwnershipToken {
                counter: 2,
                node_id: "b".into(),
            },
            source: "a".into(),
            target: "b".into(),
            cursor: None,
        };
        let frame = bridge.encode_control(&value).unwrap();
        let decoded = bridge.decode_body(&frame[4..]).unwrap();
        assert!(
            matches!(decoded.payload, DecodedPayload::Control(ControlMessage::Handoff { target, .. }) if target == "b")
        );
    }

    #[test]
    fn tampering_is_rejected() {
        let bridge = ClipboardBridge::new(&config()).unwrap();
        let mut frame = bridge
            .encode_clipboard(&ClipboardContent::text("x"))
            .unwrap();
        *frame.last_mut().unwrap() ^= 1;
        assert!(bridge.decode_body(&frame[4..]).is_err());
    }

    #[test]
    fn receive_restores_blocking_for_a_slow_large_clipboard_frame() {
        let mut receiver_config = config();
        receiver_config.node_id = "b".into();
        receiver_config.clipboard.max_transfer_megabytes = 2;
        let receiver = ClipboardBridge::new(&receiver_config).unwrap();

        let mut sender_config = config();
        sender_config.clipboard.max_transfer_megabytes = 2;
        let sender = ClipboardBridge::new(&sender_config).unwrap();
        let content = ClipboardContent {
            kind: ClipboardContentType::Png,
            name: "clipboard.png".into(),
            data: vec![0x5a; 184_419],
        };
        let frame = sender.encode_clipboard(&content).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let writer = thread::spawn(move || {
            let mut stream = TcpStream::connect(address).unwrap();
            stream.write_all(&frame[..32]).unwrap();
            thread::sleep(Duration::from_millis(50));
            stream.write_all(&frame[32..]).unwrap();
        });
        let (stream, _) = listener.accept().unwrap();
        stream.set_nonblocking(true).unwrap();
        receiver.receive(stream, None).unwrap();
        writer.join().unwrap();

        let pending = receiver.pending_clipboard.lock().unwrap();
        let received = pending.as_ref().unwrap();
        assert_eq!(received.source, "a");
        assert_eq!(received.content.kind, ClipboardContentType::Png);
        assert_eq!(received.content.data, content.data);
    }
}
