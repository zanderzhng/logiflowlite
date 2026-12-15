use crate::config::{DeviceBinding, DeviceKind, FlowDeviceConfig};
use anyhow::{Context, Result, bail};
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::collections::{BTreeMap, BTreeSet};
use std::thread;
use std::time::Duration;

const LOGITECH_VID: u16 = 0x046d;
const CHANGE_HOST: u16 = 0x1814;
const DEVICE_NAME: u16 = 0x0005;

#[derive(Clone, Debug)]
pub struct DiscoveredDevice {
    pub product_id: u16,
    pub device_index: u8,
    pub feature_index: u8,
    pub host_count: u8,
    pub current_host: u8,
    pub name: String,
    pub direct: bool,
    pub receiver_id: Option<String>,
}

impl DiscoveredDevice {
    pub fn id(&self) -> String {
        format!("{:04X}:{:02X}", self.product_id, self.device_index)
    }
    pub fn binding(&self) -> DeviceBinding {
        DeviceBinding {
            host: self.current_host,
            product_id: format!("{:04X}", self.product_id),
            device_index: self.device_index,
            feature_index: self.feature_index,
            direct: self.direct,
            receiver_id: self.receiver_id.clone(),
        }
    }

    pub fn config(&self, node: &str) -> FlowDeviceConfig {
        let lower = self.name.to_ascii_lowercase();
        let kind = if lower.contains("mouse") || lower.contains("master") {
            DeviceKind::Mouse
        } else if lower.contains("keyboard") || lower.contains("keys") || lower.contains("k370") {
            DeviceKind::Keyboard
        } else {
            DeviceKind::Other
        };
        let logical_id = self
            .name
            .chars()
            .map(|value| {
                if value.is_ascii_alphanumeric() {
                    value.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .split('-')
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        FlowDeviceConfig {
            logical_id,
            kind,
            name: self.name.clone(),
            host_count: self.host_count,
            enabled: true,
            bindings: [(node.to_owned(), self.binding())].into_iter().collect(),
        }
    }
}

pub fn list_raw() -> Result<Vec<String>> {
    let api = HidApi::new()?;
    Ok(api
        .device_list()
        .filter(|d| d.vendor_id() == LOGITECH_VID)
        .map(|d| {
            format!(
                "046D:{:04X} {} usage={:04X}:{:04X} interface={} serial={} path={}",
                d.product_id(),
                d.product_string().unwrap_or("Unknown"),
                d.usage_page(),
                d.usage(),
                d.interface_number(),
                d.serial_number().unwrap_or("-"),
                d.path().to_string_lossy()
            )
        })
        .collect())
}

pub fn scan() -> Result<Vec<DiscoveredDevice>> {
    let api = HidApi::new()?;
    let mut groups: BTreeMap<u16, Vec<DeviceInfo>> = BTreeMap::new();
    for info in api.device_list().filter(|d| d.vendor_id() == LOGITECH_VID) {
        groups
            .entry(info.product_id())
            .or_default()
            .push(info.clone());
    }
    let mut found = Vec::new();
    for (pid, infos) in groups {
        reject_multiple_receivers(pid, &infos)?;
        let receiver_id = receiver_identity(&infos);
        if let Ok(mut transport) = Transport::open(&api, &infos, false) {
            for index in 1..=6 {
                if let Some(device) = probe(
                    &mut transport,
                    pid,
                    index,
                    false,
                    receiver_id.clone(),
                    &infos,
                ) {
                    found.push(device);
                }
            }
        }
        if let Ok(mut transport) = Transport::open(&api, &infos, true)
            && let Some(device) =
                probe(&mut transport, pid, 0xff, true, receiver_id.clone(), &infos)
            && !found
                .iter()
                .any(|d| d.product_id == pid && d.device_index == 0xff)
        {
            found.push(device);
        }
    }
    Ok(found)
}

#[derive(Clone, Debug, Default)]
pub struct SwitchReport {
    pub switched: Vec<String>,
    pub failed: Vec<String>,
    pub unsupported: Vec<String>,
}

impl SwitchReport {
    pub fn success(&self) -> bool {
        self.failed.is_empty() && !self.switched.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct DeviceObservation {
    pub logical_id: String,
    pub current_host: u8,
}

type SwitchGroup<'a> = Vec<(&'a FlowDeviceConfig, &'a DeviceBinding, u8)>;

pub fn switch(
    devices: &[FlowDeviceConfig],
    source_node: &str,
    target_node: &str,
) -> Result<SwitchReport> {
    if devices.is_empty() {
        bail!("no devices are enabled in the config");
    }
    let api = HidApi::new()?;
    let all: Vec<DeviceInfo> = api
        .device_list()
        .filter(|d| d.vendor_id() == LOGITECH_VID)
        .cloned()
        .collect();
    let mut report = SwitchReport::default();
    let mut groups: BTreeMap<(u16, bool), SwitchGroup<'_>> = BTreeMap::new();
    for device in devices.iter().filter(|device| device.enabled) {
        let Some(source) = device.bindings.get(source_node) else {
            report.unsupported.push(device.logical_id.clone());
            continue;
        };
        let Some(target) = device.bindings.get(target_node) else {
            report.unsupported.push(device.logical_id.clone());
            continue;
        };
        groups
            .entry((source.product_id()?, source.direct))
            .or_default()
            .push((device, source, target.host));
    }
    for ((pid, direct), configured) in groups {
        let infos: Vec<_> = all
            .iter()
            .filter(|d| d.product_id() == pid)
            .cloned()
            .collect();
        if let Err(error) = reject_multiple_receivers(pid, &infos) {
            crate::logging::error(error.to_string());
            report.failed.extend(
                configured
                    .iter()
                    .map(|(device, _, _)| device.logical_id.clone()),
            );
            continue;
        }
        if let Some(expected) = configured
            .iter()
            .find_map(|(_, binding, _)| binding.receiver_id.as_deref())
            && receiver_identity(&infos).as_deref() != Some(expected)
        {
            crate::logging::error(format!("receiver identity mismatch for 046D:{pid:04X}"));
            report.failed.extend(
                configured
                    .iter()
                    .map(|(device, _, _)| device.logical_id.clone()),
            );
            continue;
        }
        let mut transport = match Transport::open(&api, &infos, direct) {
            Ok(value) => value,
            Err(error) => {
                crate::logging::error(format!(
                    "cannot open Logitech transport 046D:{pid:04X}: {error}"
                ));
                report.failed.extend(
                    configured
                        .iter()
                        .map(|(device, _, _)| device.logical_id.clone()),
                );
                continue;
            }
        };
        for (device, binding, target) in configured {
            if target >= device.host_count {
                crate::logging::error(format!("host {target} is invalid for {}", device.name));
                report.failed.push(device.logical_id.clone());
                continue;
            }
            match transport.write(
                binding.device_index,
                binding.feature_index,
                0x10,
                &[target, 0],
            ) {
                Ok(()) => {
                    crate::logging::info(format!("{}: requested host {target}", device.name));
                    report.switched.push(device.logical_id.clone());
                }
                Err(error) => {
                    crate::logging::error(format!("{}: switch failed: {error}", device.name));
                    report.failed.push(device.logical_id.clone());
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(report)
}

pub fn observe(devices: &[FlowDeviceConfig], node: &str) -> Result<Vec<DeviceObservation>> {
    let api = HidApi::new()?;
    let all: Vec<DeviceInfo> = api
        .device_list()
        .filter(|device| device.vendor_id() == LOGITECH_VID)
        .cloned()
        .collect();
    let mut groups: BTreeMap<(u16, bool), Vec<(&FlowDeviceConfig, &DeviceBinding)>> =
        BTreeMap::new();
    for device in devices.iter().filter(|device| device.enabled) {
        let Some(binding) = device.bindings.get(node) else {
            continue;
        };
        groups
            .entry((binding.product_id()?, binding.direct))
            .or_default()
            .push((device, binding));
    }

    let mut observations = Vec::new();
    for ((pid, direct), configured) in groups {
        let infos: Vec<_> = all
            .iter()
            .filter(|device| device.product_id() == pid)
            .cloned()
            .collect();
        reject_multiple_receivers(pid, &infos)?;
        if let Some(expected) = configured
            .iter()
            .find_map(|(_, binding)| binding.receiver_id.as_deref())
            && receiver_identity(&infos).as_deref() != Some(expected)
        {
            continue;
        }
        let Ok(mut transport) = Transport::open(&api, &infos, direct) else {
            continue;
        };
        for (device, binding) in configured {
            let Ok(status) = transport.request(binding.device_index, binding.feature_index, 0, &[])
            else {
                continue;
            };
            if status.len() >= 6 {
                observations.push(DeviceObservation {
                    logical_id: device.logical_id.clone(),
                    current_host: status[5],
                });
            }
        }
    }
    Ok(observations)
}

fn probe(
    transport: &mut Transport,
    pid: u16,
    index: u8,
    direct: bool,
    receiver_id: Option<String>,
    infos: &[DeviceInfo],
) -> Option<DiscoveredDevice> {
    let feature = feature_index(transport, index, CHANGE_HOST).ok()?;
    if feature == 0 {
        return None;
    }
    let status = transport.request(index, feature, 0, &[]).ok()?;
    if status.len() < 6 || status[4] < 2 {
        return None;
    }
    let name = device_name(transport, index)
        .ok()
        .flatten()
        .or_else(|| {
            infos
                .iter()
                .find_map(|d| d.product_string().map(str::to_owned))
        })
        .unwrap_or_else(|| format!("Logitech {pid:04X}"));
    Some(DiscoveredDevice {
        product_id: pid,
        device_index: index,
        feature_index: feature,
        host_count: status[4],
        current_host: status[5],
        name,
        direct,
        receiver_id,
    })
}

fn feature_index(transport: &mut Transport, device: u8, feature: u16) -> Result<u8> {
    let response = transport.request(device, 0, 0, &[(feature >> 8) as u8, feature as u8])?;
    Ok(*response.get(4).unwrap_or(&0))
}

fn device_name(transport: &mut Transport, device: u8) -> Result<Option<String>> {
    let feature = feature_index(transport, device, DEVICE_NAME)?;
    if feature == 0 {
        return Ok(None);
    }
    let size = transport.request(device, feature, 0, &[])?;
    let length = *size.get(4).unwrap_or(&0) as usize;
    if length == 0 {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(length);
    while bytes.len() < length {
        let response = transport.request(device, feature, 0x10, &[bytes.len() as u8])?;
        if response.len() <= 4 {
            return Ok(None);
        }
        bytes.extend(response[4..].iter().take(length - bytes.len()));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn receiver_identity(infos: &[DeviceInfo]) -> Option<String> {
    let serials: BTreeSet<_> = infos
        .iter()
        .filter_map(|d| d.serial_number())
        .filter(|s| !s.is_empty())
        .collect();
    (serials.len() == 1).then(|| (*serials.first().unwrap()).to_owned())
}

fn reject_multiple_receivers(pid: u16, infos: &[DeviceInfo]) -> Result<()> {
    let serials: BTreeSet<_> = infos
        .iter()
        .filter_map(|d| d.serial_number())
        .filter(|s| !s.is_empty())
        .collect();
    if serials.len() > 1 {
        bail!(
            "multiple physical Logitech receivers share PID {pid:04X}; v0.1 cannot bind them safely"
        );
    }
    Ok(())
}

struct Transport {
    devices: Vec<HidDevice>,
    long: bool,
    writer: Option<usize>,
}
impl Transport {
    fn open(api: &HidApi, infos: &[DeviceInfo], long: bool) -> Result<Self> {
        let preferred: Vec<_> = infos
            .iter()
            .filter(|d| d.usage_page() == 0xff00 && d.usage() == 1)
            .chain(
                infos
                    .iter()
                    .filter(|d| d.usage_page() == 0xff00 && d.usage() != 1),
            )
            .chain(infos.iter().filter(|d| d.usage_page() != 0xff00))
            .collect();
        let devices: Vec<_> = preferred
            .into_iter()
            .filter_map(|d| d.open_device(api).ok())
            .collect();
        if devices.is_empty() {
            bail!("no HID endpoint could be opened");
        }
        Ok(Self {
            devices,
            long,
            writer: None,
        })
    }
    fn report(&self, device: u8, feature: u8, function: u8, parameters: &[u8]) -> Vec<u8> {
        let mut output = vec![0u8; if self.long { 20 } else { 7 }];
        output[0] = if self.long { 0x11 } else { 0x10 };
        output[1] = device;
        output[2] = feature;
        output[3] = function | 0x0a;
        let count = parameters.len().min(output.len() - 4);
        output[4..4 + count].copy_from_slice(&parameters[..count]);
        output
    }
    fn write(&mut self, device: u8, feature: u8, function: u8, parameters: &[u8]) -> Result<()> {
        let report = self.report(device, feature, function, parameters);
        if let Some(index) = self.writer {
            self.devices[index]
                .write(&report)
                .context("HID write failed")?;
            trace(format!(
                "write endpoint={index} data={}",
                hex::encode_upper(&report)
            ));
            return Ok(());
        }
        for (index, endpoint) in self.devices.iter().enumerate() {
            match endpoint.write(&report) {
                Ok(_) => {
                    trace(format!(
                        "write endpoint={index} data={}",
                        hex::encode_upper(&report)
                    ));
                    self.writer = Some(index);
                    return Ok(());
                }
                Err(error) => trace(format!("write endpoint={index} failed: {error}")),
            }
        }
        bail!("no HID endpoint accepted the {}-byte report", report.len())
    }
    fn request(
        &mut self,
        device: u8,
        feature: u8,
        function: u8,
        parameters: &[u8],
    ) -> Result<Vec<u8>> {
        self.write(device, feature, function, parameters)?;
        for _ in 0..2 {
            for endpoint in &self.devices {
                let mut input = [0u8; 64];
                match endpoint.read_timeout(&mut input, 100) {
                    Ok(count)
                        if count >= 4
                            && input[1] == device
                            && input[2] == feature
                            && input[3] & 0xf0 == function =>
                    {
                        let logical = match input[0] {
                            0x10 => count.min(7),
                            0x11 => count.min(20),
                            _ => count,
                        };
                        return Ok(input[..logical].to_vec());
                    }
                    Ok(count) => trace(format!(
                        "read count={count} data={}",
                        hex::encode_upper(&input[..count.min(input.len())])
                    )),
                    Err(error) => trace(format!("read failed: {error}")),
                }
            }
        }
        bail!("HID++ request timed out")
    }
}

fn trace(message: String) {
    if std::env::var_os("LOGIFLOWLITE_HID_TRACE").is_some() {
        eprintln!("HID trace: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_and_long_reports_match_hidpp() {
        let short = Transport {
            devices: vec![],
            long: false,
            writer: None,
        };
        assert_eq!(
            short.report(3, 7, 0x10, &[2, 0]),
            vec![0x10, 3, 7, 0x1a, 2, 0, 0]
        );
        let long = Transport {
            devices: vec![],
            long: true,
            writer: None,
        }
        .report(3, 7, 0, &[]);
        assert_eq!(long.len(), 20);
        assert_eq!(&long[..4], &[0x11, 3, 7, 0x0a]);
    }
}
