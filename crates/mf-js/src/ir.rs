//! The IR that `defineDevice()` of `packages/sdk` returns (`DESIGN.md §2.4`), and its lowering to `logic.lbc` sections. The
//! SDK has checked it: what is checked here could damage something, or would not fit the formats.

use std::collections::{BTreeMap, BTreeSet};

use mf_bundle::{
    AcDimmerCfg, BusConfig, ConfigSection, EndpointConfig, RouteEntry, RoutesSection, SourceKind,
    UartCfg,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::JsError;

const IR_SCHEMA_VERSION: u32 = 1;
const ON_OFF: u32 = 0x0006;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceBuildIR {
    pub schema_version: u32,
    /// Device slug (output paths, ProductID hash, OTA version strings).
    pub name: String,
    /// Matter BasicInformation ProductName.
    pub display_name: String,
    pub board: String,
    pub radio: String,
    pub buses: Vec<BusIR>,
    pub endpoints: Vec<EndpointIR>,
    pub device_modules: Vec<DeviceModuleIR>,
    pub lambdas: Vec<LambdaIR>,
}

/// `{ "id": 1, "kind": "i2c", "sda": 6, "scl": 7, "freqHz": 400000, ... }`
#[derive(Debug, Clone, Deserialize)]
pub struct BusIR {
    pub id: u8,
    #[serde(flatten)]
    pub bus: Bus,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Bus {
    GpioIn {
        pin: u8,
        pull: Pull,
        debounce_ms: u16,
        inverted: bool,
    },
    GpioOut {
        pin: u8,
        inverted: bool,
        open_drain: bool,
        initial_level: u8,
    },
    I2c {
        sda: u8,
        scl: u8,
        freq_hz: u32,
        clock_stretch_ms: u16,
    },
    Pwm {
        pin: u8,
        freq_hz: u32,
        resolution_bits: u8,
        inverted: bool,
    },
    Adc {
        pin: u8,
        attenuation_db: f64,
    },
    Uart {
        tx: u8,
        rx: u8,
        baud: u32,
        data_bits: u8,
        parity: Parity,
        stop_bits: u8,
    },
    RmtTx {
        pin: u8,
    },
    RmtLed {
        pin: u8,
        led_count: u16,
        color_order: ColorOrder,
    },
    AcDimmer(AcDimmerIR),
}

/// `MF_PULL_*`
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pull {
    None = 0,
    Up = 1,
    Down = 2,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    None = 0,
    Odd = 1,
    Even = 2,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ColorOrder {
    Grb = 0,
    Rgb = 1,
}

/// Powers are fractions 0..1.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcDimmerIR {
    pub gate_pin: u8,
    pub zero_cross_pin: u8,
    pub zero_cross_pull: Pull,
    pub inverted: bool,
    pub min: f64,
    pub max: f64,
    pub ramp_ms: u16,
    pub zero_offset_us: i16,
    pub start_boost_ms: u16,
    pub start_boost_power: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointIR {
    pub local_id: u16,
    pub slug: String,
    pub name: String,
    pub device_type_id: u16,
    pub device_type_name: String,
    /// The slugs of `cluster_ids`.
    pub clusters: Vec<String>,
    pub cluster_ids: Vec<u32>,
    pub output_bus_id: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceModuleIR {
    pub id: u16,
    pub specifier: String,
    pub config: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LambdaIR {
    pub handler_id: u16,
    pub source_id: u16,
    pub source_kind: SourceKind,
    pub param: u16,
    pub env: Map<String, Value>,
    pub source: String,
}

impl LambdaIR {
    pub fn describe(&self) -> String {
        let id = self.source_id;
        let what = match self.source_kind {
            SourceKind::GpioClick => format!("gpio_click on bus {id}"),
            SourceKind::MatterAttr => {
                format!("matter_attr endpoint {id} attr {:#06x}", self.param)
            }
            SourceKind::TimerInterval => {
                format!("timer {id} every {}ms", u32::from(self.param) * 100)
            }
            SourceKind::UartFrame => format!("uart_frame on bus {id}"),
        };
        format!("lambda #{} ({what})", self.handler_id)
    }
}

fn invalid(msg: impl Into<String>) -> JsError {
    JsError::InvalidIr(msg.into())
}

impl DeviceBuildIR {
    pub fn validate(&self) -> Result<(), JsError> {
        if self.schema_version != IR_SCHEMA_VERSION {
            return Err(invalid(format!(
                "unsupported schemaVersion {} (expected {IR_SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        let mut outputs = BTreeSet::new();
        for ep in &self.endpoints {
            for id in &ep.cluster_ids {
                if mf_linker::cluster_by_id(*id).is_none() {
                    return Err(invalid(format!(
                        "endpoint `{}`: cluster {id:#06x} is not one of the 12 v1 starter clusters",
                        ep.slug
                    )));
                }
            }
            // The bus config has room for one `link_ep`
            if let Some(bus) = ep.output_bus_id.filter(|bus| !outputs.insert(*bus)) {
                return Err(invalid(format!(
                    "endpoint `{}`: output bus {bus} already drives another endpoint",
                    ep.slug
                )));
            }
        }
        self.buses_to_config()?;
        Ok(())
    }

    /// All (deduplicated, sorted) Matter cluster IDs across endpoints.
    pub fn cluster_ids(&self) -> Vec<u32> {
        let ids = self.endpoints.iter().flat_map(|e| &e.cluster_ids);
        let set: BTreeSet<u32> = ids.copied().collect();
        set.into_iter().collect()
    }

    /// Outputs the firmware drives itself from OnOff + CurrentLevel (`DESIGN.md §2.2`, "Linked light outputs"), as bus ID
    /// → endpoint `localId`: pwm and ac_dimmer buses that are the output of an endpoint with OnOff.
    pub fn linked_outputs(&self) -> BTreeMap<u8, u16> {
        self.endpoints
            .iter()
            .filter(|ep| ep.cluster_ids.contains(&ON_OFF))
            .filter_map(|ep| {
                let bus = self.buses.iter().find(|b| Some(b.id) == ep.output_bus_id)?;
                matches!(bus.bus, Bus::Pwm { .. } | Bus::AcDimmer(_))
                    .then_some((bus.id, ep.local_id))
            })
            .collect()
    }

    /// `features` of `sdk-manifest.json` the device cannot run without.
    pub fn required_sdk_features(&self) -> Vec<&'static str> {
        let mut features = Vec::new();
        if !self.linked_outputs().is_empty() {
            features.push(mf_linker::SDK_FEATURE_LIGHT_LINK);
        }
        if self.buses.iter().any(|b| matches!(b.bus, Bus::AcDimmer(_))) {
            features.push(mf_linker::SDK_FEATURE_AC_DIMMER);
        }
        features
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
            buses: self.buses_to_config()?,
        })
    }

    /// Section 2 (`routes`): one route per lambda plus `extra` synthetic routes. Lambdas watch the first cluster of their
    /// endpoint.
    pub fn routes_section(&self, extra: &[RouteEntry]) -> RoutesSection {
        let mut routes: Vec<_> = self
            .lambdas
            .iter()
            .map(|l| RouteEntry {
                source_id: l.source_id,
                source_kind: l.source_kind,
                cluster: u8::from(l.source_kind == SourceKind::MatterAttr),
                handler_id: l.handler_id,
                param: l.param,
            })
            .collect();
        routes.extend_from_slice(extra);
        RoutesSection { routes }
    }

    /// PWM buses get LEDC channels in declaration order and one LEDC timer per distinct (frequency, resolution).
    fn buses_to_config(&self) -> Result<Vec<BusConfig>, JsError> {
        let links = self.linked_outputs();
        let mut pwm_timers: Vec<(u32, u8)> = Vec::new();
        let mut pwm_channel = 0u8;
        let mut out = Vec::with_capacity(self.buses.len());
        for BusIR { id, bus } in &self.buses {
            let id = *id;
            let link_ep = links.get(&id).copied().unwrap_or(0);
            out.push(match *bus {
                Bus::GpioIn {
                    pin,
                    pull,
                    debounce_ms,
                    inverted,
                } => BusConfig::gpio_in(id, pin, pull as u8, inverted, debounce_ms),
                Bus::GpioOut {
                    pin,
                    inverted,
                    open_drain,
                    initial_level,
                } => BusConfig::gpio_out(id, pin, initial_level != 0, open_drain, inverted),
                Bus::I2c {
                    sda,
                    scl,
                    freq_hz,
                    clock_stretch_ms,
                } => BusConfig::i2c(id, sda, scl, freq_hz, clock_stretch_ms),
                Bus::Pwm {
                    pin,
                    freq_hz,
                    resolution_bits,
                    inverted,
                } => {
                    let wanted = (freq_hz, resolution_bits);
                    let timer = pwm_timers.iter().position(|t| *t == wanted);
                    let timer = timer.unwrap_or_else(|| {
                        pwm_timers.push(wanted);
                        pwm_timers.len() - 1
                    });
                    if timer > 3 || pwm_channel > 5 {
                        return Err(invalid(format!(
                            "bus {id}: out of LEDC resources (max 6 PWM channels / 4 distinct frequencies)"
                        )));
                    }
                    pwm_channel += 1;
                    BusConfig::pwm(
                        id,
                        pin,
                        pwm_channel - 1,
                        timer as u8,
                        resolution_bits,
                        freq_hz,
                        inverted,
                        link_ep,
                    )
                }
                Bus::Adc {
                    pin,
                    attenuation_db,
                } => {
                    let atten = [0.0, 2.5, 6.0, 12.0]
                        .iter()
                        .position(|db| *db == attenuation_db)
                        .ok_or_else(|| {
                            invalid(format!("bus {id}: unknown attenuationDb {attenuation_db}"))
                        })?;
                    BusConfig::adc(id, pin, atten as u8 + 1)
                }
                Bus::Uart {
                    tx,
                    rx,
                    baud,
                    data_bits,
                    parity,
                    stop_bits,
                } => {
                    if data_bits > 8 || stop_bits > 2 {
                        return Err(invalid(format!(
                            "bus {id}: {data_bits} data bits and {stop_bits} stop bits"
                        )));
                    }
                    BusConfig::uart(
                        id,
                        UartCfg {
                            tx,
                            rx,
                            baud,
                            data_bits,
                            parity: parity as u8,
                            stop_bits,
                        },
                    )
                }
                Bus::RmtTx { pin } => BusConfig::rmt_tx(id, pin),
                Bus::RmtLed {
                    pin,
                    led_count,
                    color_order,
                } => BusConfig::rmt_led(id, pin, color_order as u8, led_count),
                Bus::AcDimmer(ref d) => BusConfig::ac_dimmer(id, ac_dimmer_cfg(id, d, link_ep)?),
            });
        }
        self.check_ac_dimmers()?;
        Ok(out)
    }

    /// Rules across the AC dimmers of a device: one mains phase on one zero-cross input, and no other bus on a pin that
    /// switches or times the mains.
    fn check_ac_dimmers(&self) -> Result<(), JsError> {
        let dimmers: Vec<(u8, &AcDimmerIR)> = self
            .buses
            .iter()
            .filter_map(|b| match &b.bus {
                Bus::AcDimmer(d) => Some((b.id, d)),
                _ => None,
            })
            .collect();
        if dimmers.len() > MAX_AC_DIMMERS {
            return Err(invalid(format!(
                "{} ac_dimmer buses, at most {MAX_AC_DIMMERS} per device",
                dimmers.len()
            )));
        }
        let input = |d: &AcDimmerIR| (d.zero_cross_pin, d.zero_cross_pull as u8, d.zero_offset_us);
        for (id, d) in &dimmers {
            let (first_id, first) = &dimmers[0];
            if input(d) != input(first) {
                return Err(invalid(format!(
                    "bus {id} (ac_dimmer): zeroCrossPin, zeroCrossPull and zeroOffsetUs must equal those of bus {first_id}: \
                     all ac_dimmer buses share one zero-cross input"
                )));
            }
            for other in self.buses.iter().filter(|o| o.id != *id) {
                let mut pins = other.bus.own_pins().into_iter();
                if let Some(pin) = pins.find(|pin| [d.gate_pin, d.zero_cross_pin].contains(pin)) {
                    return Err(invalid(format!(
                        "bus {id} (ac_dimmer): GPIO{pin} is also used by bus {}",
                        other.id
                    )));
                }
            }
        }
        Ok(())
    }
}

impl Bus {
    /// Without the zero-cross pin, which the dimmers share.
    fn own_pins(&self) -> Vec<u8> {
        match *self {
            Bus::GpioIn { pin, .. }
            | Bus::GpioOut { pin, .. }
            | Bus::Pwm { pin, .. }
            | Bus::Adc { pin, .. }
            | Bus::RmtTx { pin }
            | Bus::RmtLed { pin, .. } => vec![pin],
            Bus::I2c { sda, scl, .. } => vec![sda, scl],
            Bus::Uart { tx, rx, .. } => vec![tx, rx],
            Bus::AcDimmer(ref d) => vec![d.gate_pin],
        }
    }
}

/// AC dimmers per device: the MCPWM timer that follows the mains has 3 operators, one gate each.
const MAX_AC_DIMMERS: usize = 3;

/// Zero means "default" in the firmware struct, so a `max` or boost power that rounds to zero is rejected.
fn ac_dimmer_cfg(id: u8, d: &AcDimmerIR, link_ep: u16) -> Result<AcDimmerCfg, JsError> {
    let q16 = |fraction: f64| (fraction * 65535.0).round() as u16;
    let cfg = AcDimmerCfg {
        gate_pin: d.gate_pin,
        zc_pin: d.zero_cross_pin,
        zc_pull: d.zero_cross_pull as u8,
        inverted: d.inverted,
        link_ep,
        min_power: q16(d.min),
        max_power: q16(d.max),
        ramp_ms: d.ramp_ms,
        zc_offset_us: d.zero_offset_us,
        boost_ms: d.start_boost_ms,
        boost_power: q16(d.start_boost_power),
    };
    let powers = [d.min, d.max, d.start_boost_power];
    let problem = if !powers.iter().all(|p| (0.0..=1.0).contains(p)) {
        "`min`, `max` and `startBoostPower` must be in 0..1"
    } else if !(10..=10_000).contains(&d.ramp_ms) {
        "`rampMs` must be in 10..10000"
    } else if !(-2000..=2000).contains(&d.zero_offset_us) {
        "`zeroOffsetUs` must be in -2000..2000"
    } else if d.start_boost_ms > 2000 {
        "`startBoostMs` must be in 0..2000"
    } else if cfg.gate_pin == cfg.zc_pin {
        "`gatePin` and `zeroCrossPin` must be different pins"
    } else if cfg.min_power >= cfg.max_power {
        "`min` must be below `max`"
    } else if cfg.boost_power == 0 {
        "`startBoostPower` must be above 0"
    } else {
        return Ok(cfg);
    };
    Err(invalid(format!("bus {id} (ac_dimmer): {problem}")))
}
