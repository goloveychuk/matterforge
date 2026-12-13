//! Host builder JSON IR (`DESIGN.md §2.4`) and its lowering to `logic.lbc` sections.

use std::collections::{BTreeMap, BTreeSet};

use mf_bundle::{
    BusConfig, BusKind, ConfigSection, EndpointConfig, RouteEntry, RoutesSection, SourceKind,
    UartCfg,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::JsError;

pub const IR_SCHEMA_VERSION: u32 = 1;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceBuildIR {
    pub schema_version: u32,
    /// Device slug (output paths, ProductID hash, OTA version strings).
    pub name: String,
    /// Matter BasicInformation ProductName (fctry `mf/product_name`); IRs of older SDKs omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub board: String,
    #[serde(default)]
    pub radio: String,
    #[serde(default = "default_true")]
    pub bridge: bool,
    #[serde(default)]
    pub buses: Vec<BusIR>,
    #[serde(default)]
    pub endpoints: Vec<EndpointIR>,
    #[serde(default)]
    pub device_modules: Vec<DeviceModuleIR>,
    #[serde(default)]
    pub lambdas: Vec<LambdaIR>,
}

/// `{ "id": 1, "kind": "i2c", "sda": 6, "scl": 7, "freqHz": 400000, ... }`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusIR {
    pub id: u8,
    pub kind: String,
    #[serde(flatten)]
    pub params: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointIR {
    pub local_id: u16,
    pub slug: String,
    pub name: String,
    pub device_type_id: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type_name: Option<String>,
    #[serde(default)]
    pub clusters: Vec<String>,
    #[serde(default)]
    pub cluster_ids: Vec<u32>,
    #[serde(default)]
    pub features: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bus_id: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceModuleIR {
    pub id: u16,
    pub specifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(default)]
    pub config: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LambdaIR {
    pub handler_id: u16,
    pub source_id: u16,
    pub source_kind: String,
    #[serde(default)]
    pub param: u16,
    #[serde(default)]
    pub env: Map<String, Value>,
    pub source: String,
}

impl LambdaIR {
    pub fn describe(&self) -> String {
        let what = match self.source_kind.as_str() {
            "gpio_click" => format!("gpio_click on bus {}", self.source_id),
            "matter_attr" => format!(
                "matter_attr endpoint {} attr {:#06x}",
                self.source_id, self.param
            ),
            "timer_interval" => format!(
                "timer {} every {}ms",
                self.source_id,
                u32::from(self.param) * 100
            ),
            "uart_frame" => format!("uart_frame on bus {}", self.source_id),
            "driver_poll" => format!(
                "driver_poll module {} every {}s",
                self.source_id, self.param
            ),
            other => other.to_string(),
        };
        format!("lambda #{} ({what})", self.handler_id)
    }
}

fn invalid(msg: impl Into<String>) -> JsError {
    JsError::InvalidIr(msg.into())
}

fn walk_handles(
    v: &Value,
    path: &str,
    f: &mut dyn FnMut(&str, &str, u64) -> Result<(), JsError>,
) -> Result<(), JsError> {
    match v {
        Value::Object(m) => {
            for key in ["__mf_ep", "__mf_bus", "__mf_module"] {
                if let Some(id) = m.get(key) {
                    let id = id
                        .as_u64()
                        .ok_or_else(|| invalid(format!("{path}: `{key}` must be an integer")))?;
                    return f(path, key, id);
                }
            }
            for (k, v) in m {
                walk_handles(v, &format!("{path}.{k}"), f)?;
            }
            Ok(())
        }
        Value::Array(a) => {
            for (i, v) in a.iter().enumerate() {
                walk_handles(v, &format!("{path}[{i}]"), f)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl DeviceBuildIR {
    /// Matter BasicInformation ProductName: `displayName`, else the slug.
    pub fn product_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }

    /// Structural + semantic validation (IDs, references, the 12 v1 starter clusters, lengths).
    pub fn validate(&self) -> Result<(), JsError> {
        if self.schema_version != IR_SCHEMA_VERSION {
            return Err(invalid(format!(
                "unsupported schemaVersion {} (expected {IR_SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        if self.name.trim().is_empty() {
            return Err(invalid("device `name` must not be empty"));
        }
        if let Some(d) = &self.display_name {
            if d.trim().is_empty() || d.len() > 32 || d.contains('\0') {
                return Err(invalid(format!(
                    "device `displayName` {d:?} must be 1-32 bytes without NUL"
                )));
            }
        }
        if !self.radio.is_empty() && !matches!(self.radio.as_str(), "wifi" | "thread") {
            return Err(invalid(format!(
                "radio `{}` must be \"wifi\" or \"thread\"",
                self.radio
            )));
        }

        let mut bus_kinds = BTreeMap::new();
        for b in &self.buses {
            let kind = BusKind::parse(&b.kind)
                .ok_or_else(|| invalid(format!("bus {}: unknown kind `{}`", b.id, b.kind)))?;
            if bus_kinds.insert(b.id, kind).is_some() {
                return Err(invalid(format!("duplicate bus id {}", b.id)));
            }
        }
        buses_to_config(&self.buses)?;

        let mut eps = BTreeSet::new();
        let mut slugs = BTreeSet::new();
        for ep in &self.endpoints {
            if ep.local_id == 0 || !eps.insert(ep.local_id) {
                return Err(invalid(format!(
                    "endpoint `{}`: localId {} must be unique and >= 1",
                    ep.slug, ep.local_id
                )));
            }
            if ep.slug.is_empty() || ep.slug.len() > 255 || !slugs.insert(ep.slug.clone()) {
                return Err(invalid(format!(
                    "endpoint slug `{}` must be unique, non-empty and <= 255 bytes",
                    ep.slug
                )));
            }
            if ep.name.len() > 255 {
                return Err(invalid(format!(
                    "endpoint `{}`: name longer than 255 bytes",
                    ep.slug
                )));
            }
            if ep.cluster_ids.is_empty() {
                return Err(invalid(format!("endpoint `{}` has no clusters", ep.slug)));
            }
            if !ep.clusters.is_empty() && ep.clusters.len() != ep.cluster_ids.len() {
                return Err(invalid(format!(
                    "endpoint `{}`: clusters and clusterIds differ in length",
                    ep.slug
                )));
            }
            for (i, id) in ep.cluster_ids.iter().enumerate() {
                let def = mf_linker::cluster_by_id(*id).ok_or_else(|| {
                    invalid(format!(
                        "endpoint `{}`: cluster {id:#06x} is not one of the 12 v1 starter clusters",
                        ep.slug
                    ))
                })?;
                if let Some(slug) = ep.clusters.get(i) {
                    if slug != def.slug {
                        return Err(invalid(format!(
                            "endpoint `{}`: cluster `{slug}` does not match id {id:#06x} (`{}`)",
                            ep.slug, def.slug
                        )));
                    }
                }
            }
            if let Some(bus) = ep.output_bus_id {
                match bus_kinds.get(&bus) {
                    Some(BusKind::GpioOut | BusKind::Pwm | BusKind::RmtLed) => {}
                    Some(k) => {
                        return Err(invalid(format!(
                            "endpoint `{}`: output bus {bus} is {} (need gpio_out, pwm or rmt_led)",
                            ep.slug,
                            k.as_str()
                        )))
                    }
                    None => {
                        return Err(invalid(format!(
                            "endpoint `{}`: output bus {bus} does not exist",
                            ep.slug
                        )))
                    }
                }
            }
        }

        let mut modules = BTreeSet::new();
        for m in &self.device_modules {
            if !modules.insert(m.id) {
                return Err(invalid(format!("duplicate device module id {}", m.id)));
            }
            if m.specifier.is_empty() {
                return Err(invalid(format!(
                    "device module {} has an empty specifier",
                    m.id
                )));
            }
        }

        let mut check_handles = |path: &str, key: &str, id: u64| -> Result<(), JsError> {
            let (ok, what) = match key {
                "__mf_ep" => (eps.contains(&(id as u16)), "endpoint"),
                "__mf_bus" => (bus_kinds.contains_key(&(id as u8)), "bus"),
                _ => (modules.contains(&(id as u16)), "device module"),
            };
            if ok {
                Ok(())
            } else {
                Err(invalid(format!("{path}: references unknown {what} {id}")))
            }
        };
        for m in &self.device_modules {
            walk_handles(
                &m.config,
                &format!("deviceModules[{}].config", m.id),
                &mut check_handles,
            )?;
        }

        let mut handlers = BTreeSet::new();
        for l in &self.lambdas {
            if l.handler_id == 0 || !handlers.insert(l.handler_id) {
                return Err(invalid(format!(
                    "{}: handlerId must be unique and >= 1",
                    l.describe()
                )));
            }
            let kind = SourceKind::parse(&l.source_kind).ok_or_else(|| {
                invalid(format!(
                    "{}: unknown sourceKind `{}`",
                    l.describe(),
                    l.source_kind
                ))
            })?;
            let source_ok = match kind {
                SourceKind::GpioClick => {
                    bus_kinds.get(&(l.source_id as u8)) == Some(&BusKind::GpioIn)
                }
                SourceKind::UartFrame => {
                    bus_kinds.get(&(l.source_id as u8)) == Some(&BusKind::Uart)
                }
                SourceKind::MatterAttr => eps.contains(&l.source_id),
                SourceKind::DriverPoll => modules.contains(&l.source_id),
                SourceKind::TimerInterval => l.param > 0,
            };
            if !source_ok {
                return Err(invalid(format!(
                    "{}: invalid source {} for {}",
                    l.describe(),
                    l.source_id,
                    l.source_kind
                )));
            }
            if l.source.trim().is_empty() {
                return Err(invalid(format!("{}: empty source", l.describe())));
            }
            for (k, v) in &l.env {
                walk_handles(v, &format!("{}: env.{k}", l.describe()), &mut check_handles)?;
            }
        }
        Ok(())
    }

    /// All (deduplicated, sorted) Matter cluster IDs across endpoints.
    pub fn cluster_ids(&self) -> Vec<u32> {
        let set: BTreeSet<u32> = self
            .endpoints
            .iter()
            .flat_map(|e| e.cluster_ids.iter().copied())
            .collect();
        set.into_iter().collect()
    }

    /// Section 1 (`config`).
    pub fn config_section(&self) -> Result<ConfigSection, JsError> {
        Ok(ConfigSection {
            endpoints: self
                .endpoints
                .iter()
                .map(|e| EndpointConfig {
                    local_id: e.local_id,
                    device_type_id: e.device_type_id,
                    slug: e.slug.clone(),
                    name: e.name.clone(),
                    cluster_ids: e.cluster_ids.clone(),
                })
                .collect(),
            buses: buses_to_config(&self.buses)?,
        })
    }

    /// Section 2 (`routes`): one route per lambda plus `extra` synthetic routes.
    pub fn routes_section(&self, extra: &[RouteEntry]) -> Result<RoutesSection, JsError> {
        let mut routes = Vec::with_capacity(self.lambdas.len() + extra.len());
        for l in &self.lambdas {
            routes.push(RouteEntry {
                source_id: l.source_id,
                source_kind: SourceKind::parse(&l.source_kind)
                    .ok_or_else(|| invalid(format!("unknown sourceKind `{}`", l.source_kind)))?,
                handler_id: l.handler_id,
                param: l.param,
            });
        }
        routes.extend_from_slice(extra);
        Ok(RoutesSection { routes })
    }
}

fn param<'a>(b: &'a BusIR, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| b.params.get(*k))
        .filter(|v| !v.is_null())
}

/// Integer parameter (`true`/`false` count as 1/0) looked up under any of `keys`.
fn param_u64(b: &BusIR, keys: &[&str], default: Option<u64>, max: u64) -> Result<u64, JsError> {
    let v = match param(b, keys) {
        None => default
            .ok_or_else(|| invalid(format!("bus {} ({}): missing `{}`", b.id, b.kind, keys[0])))?,
        Some(Value::Bool(x)) => *x as u64,
        Some(v) => v.as_u64().ok_or_else(|| {
            invalid(format!(
                "bus {} ({}): `{}` must be a non-negative integer",
                b.id, b.kind, keys[0]
            ))
        })?,
    };
    if v > max {
        return Err(invalid(format!(
            "bus {} ({}): `{}` = {v} exceeds {max}",
            b.id, b.kind, keys[0]
        )));
    }
    Ok(v)
}

/// Optional pin: absent / negative → `0xFF` (unused).
fn opt_pin(b: &BusIR, keys: &[&str]) -> Result<u8, JsError> {
    match param(b, keys) {
        Some(v) if v.as_i64().is_some_and(|x| x < 0) => Ok(0xFF),
        _ => param_u64(b, keys, Some(0xFF), 0xFF).map(|v| v as u8),
    }
}

fn param_str<'a>(b: &'a BusIR, keys: &[&str], default: &'a str) -> &'a str {
    param(b, keys).and_then(Value::as_str).unwrap_or(default)
}

/// Lower IR buses to their Section 1 `mf_cfg_*_t` blobs (see [`mf_bundle::BusConfig`]). PWM buses get
/// LEDC channels in declaration order and one LEDC timer per distinct (frequency, resolution).
pub fn buses_to_config(buses: &[BusIR]) -> Result<Vec<BusConfig>, JsError> {
    let mut pwm_timers: Vec<(u32, u8)> = Vec::new();
    let mut pwm_channel = 0u8;
    let mut out = Vec::with_capacity(buses.len());
    for b in buses {
        let kind = BusKind::parse(&b.kind)
            .ok_or_else(|| invalid(format!("bus {}: unknown kind `{}`", b.id, b.kind)))?;
        let pin = |keys: &[&str]| param_u64(b, keys, None, 0xFE).map(|v| v as u8);
        out.push(match kind {
            BusKind::GpioIn => {
                let pull = match param_str(b, &["pull"], "none") {
                    "none" => 0,
                    "up" => 1,
                    "down" => 2,
                    other => return Err(invalid(format!("bus {}: pull `{other}` must be none|up|down", b.id))),
                };
                BusConfig::gpio_in(
                    b.id,
                    pin(&["pin"])?,
                    pull,
                    param_u64(b, &["inverted", "activeLow"], Some(0), 1)? != 0,
                    param_u64(b, &["debounceMs"], Some(30), 0xFFFF)? as u16,
                )
            }
            BusKind::GpioOut => BusConfig::gpio_out(
                b.id,
                pin(&["pin"])?,
                param_u64(b, &["initialLevel", "initial"], Some(0), 1)? != 0,
                param_u64(b, &["openDrain"], Some(0), 1)? != 0,
                param_u64(b, &["inverted"], Some(0), 1)? != 0,
            ),
            BusKind::I2c => BusConfig::i2c_full(
                b.id,
                pin(&["sda"])?,
                pin(&["scl"])?,
                param_u64(b, &["port"], Some(0xFF), 0xFF)? as u8,
                param_u64(b, &["internalPullup"], Some(0), 1)? != 0,
                param_u64(b, &["freqHz"], Some(100_000), u32::MAX as u64)? as u32,
                param_u64(b, &["clockStretchMs"], Some(0), 0xFFFF)? as u16,
                param_u64(b, &["timeoutMs"], Some(0), 0xFFFF)? as u16,
            ),
            BusKind::Pwm => {
                let freq = param_u64(b, &["freqHz"], Some(5_000), u32::MAX as u64)? as u32;
                let res = param_u64(b, &["resolutionBits"], Some(13), 20)? as u8;
                let timer = match pwm_timers.iter().position(|t| *t == (freq, res)) {
                    Some(t) => t,
                    None => {
                        pwm_timers.push((freq, res));
                        pwm_timers.len() - 1
                    }
                };
                if timer > 3 || pwm_channel > 5 {
                    return Err(invalid(format!("bus {}: out of LEDC resources (max 6 PWM channels / 4 distinct frequencies)", b.id)));
                }
                let cfg = BusConfig::pwm(b.id, pin(&["pin"])?, pwm_channel, timer as u8, res, freq, param_u64(b, &["inverted"], Some(0), 1)? != 0);
                pwm_channel += 1;
                cfg
            }
            BusKind::Adc => {
                let atten = match param(b, &["attenuationDb"]).and_then(Value::as_f64) {
                    Some(0.0) => 1,
                    Some(2.5) => 2,
                    Some(6.0) => 3,
                    Some(12.0) => 4,
                    Some(db) => return Err(invalid(format!("bus {}: attenuationDb {db} must be 0, 2.5, 6 or 12", b.id))),
                    None => param_u64(b, &["atten"], Some(0), 4)? as u8,
                };
                BusConfig::adc(b.id, pin(&["pin"])?, atten)
            }
            BusKind::Uart => {
                let parity = match param_str(b, &["parity"], "none") {
                    "none" => 0,
                    "odd" => 1,
                    "even" => 2,
                    other => return Err(invalid(format!("bus {}: parity `{other}` must be none|odd|even", b.id))),
                };
                BusConfig::uart(
                    b.id,
                    UartCfg {
                        port: param_u64(b, &["port"], Some(1), 2)? as u8,
                        tx: opt_pin(b, &["tx"])?,
                        rx: opt_pin(b, &["rx"])?,
                        de_re: opt_pin(b, &["deRe"])?,
                        baud: param_u64(b, &["baud"], Some(115_200), u32::MAX as u64)? as u32,
                        data_bits: param_u64(b, &["dataBits"], Some(8), 8)? as u8,
                        parity,
                        stop_bits: param_u64(b, &["stopBits"], Some(1), 2)? as u8,
                        frame_gap_ms: param_u64(b, &["frameGapMs"], Some(0), 0xFF)? as u8,
                        rx_buf: param_u64(b, &["rxBuf"], Some(0), 0xFFFF)? as u16,
                    },
                )
            }
            BusKind::RmtTx => BusConfig::rmt_tx(
                b.id,
                pin(&["pin"])?,
                param_u64(b, &["carrierHz"], Some(0), u32::MAX as u64)? as u32,
                param_u64(b, &["carrierDutyPct"], Some(0), 100)? as u8,
            ),
            BusKind::RmtLed => {
                let order = match param_str(b, &["colorOrder", "order"], "GRB") {
                    "GRB" | "grb" => 0,
                    "RGB" | "rgb" => 1,
                    other => return Err(invalid(format!("bus {}: colorOrder `{other}` must be GRB|RGB", b.id))),
                };
                BusConfig::rmt_led(b.id, pin(&["pin"])?, order, param_u64(b, &["ledCount", "count"], Some(1), 0xFFFF)? as u16)
            }
        });
    }
    Ok(out)
}
