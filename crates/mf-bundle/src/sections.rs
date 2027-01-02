//! Section 1 (`config`) and Section 2 (`routes`) of `logic.lbc` (`DESIGN.md §2.2`).

use serde::{Deserialize, Serialize};

use crate::{BundleError, Result};

/// `mf_bus_kind_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum BusKind {
    GpioIn = 1,
    GpioOut = 2,
    I2c = 3,
    Pwm = 4,
    Adc = 5,
    Uart = 6,
    RmtTx = 7,
    RmtLed = 8,
    AcDimmer = 9,
}

/// `mf_route_source_kind_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SourceKind {
    GpioClick = 1,
    MatterAttr = 2,
    TimerInterval = 3,
    UartFrame = 4,
}

/// One Matter endpoint in Section 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointConfig {
    pub local_id: u16,
    pub device_type_id: u16,
    pub slug: String,
    pub name: String,
    pub cluster_ids: Vec<u32>,
}

/// One HAL bus in Section 1. `cfg` is the kind-specific packed little-endian struct consumed by the
/// firmware HAL (`mf_cfg_*_t` in `firmware/core/components/hal_bridge/include/mf_hal.h`; shorter blobs
/// are zero-extended there, and a zero field always means "default"):
///
/// | kind | bytes | layout |
/// | --- | :---: | --- |
/// | `gpio_in`  | 6  | `u8 pin, u8 pull (0 none/1 up/2 down), u8 active_low, u8 rsv, u16 debounce_ms` |
/// | `gpio_out` | 4  | `u8 pin, u8 initial_level, u8 open_drain, u8 inverted` |
/// | `i2c`      | 12 | `u8 sda, u8 scl, u8 port, u8 internal_pullup, u32 freq_hz, u16 clock_stretch_ms, u16 timeout_ms` |
/// | `pwm`      | 11 | `u8 pin, u8 channel, u8 timer, u8 resolution_bits, u32 freq_hz, u8 inverted, u16 link_ep` |
/// | `adc`      | 2  | `u8 pin, u8 atten (0 default=12dB, 1=0dB, 2=2.5dB, 3=6dB, 4=12dB)` |
/// | `uart`     | 14 | `u8 port, u8 tx, u8 rx, u8 de_re, u32 baud, u8 data_bits, u8 parity, u8 stop_bits, u8 frame_gap_ms, u16 rx_buf` |
/// | `rmt_tx`   | 9  | `u8 pin, u8 rsv[3], u32 carrier_hz, u8 carrier_duty_pct` |
/// | `rmt_led`  | 4  | `u8 pin, u8 order (0 GRB/1 RGB), u16 led_count` |
/// | `ac_dimmer` | 18 | `u8 gate_pin, u8 zc_pin, u8 zc_pull, u8 inverted, u16 link_ep, u16 min_power, u16 max_power, u16 ramp_ms, i16 zc_offset_us, u16 boost_ms, u16 boost_power` |
///
/// `link_ep` is the `local_id` of the endpoint whose OnOff + CurrentLevel drive the output in firmware, 0 = none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusConfig {
    pub bus_id: u8,
    pub kind: BusKind,
    pub cfg: Vec<u8>,
}

/// The fields of `mf_cfg_uart_t` that device.ts can set.
#[derive(Debug, Clone, Copy)]
pub struct UartCfg {
    pub tx: u8,
    pub rx: u8,
    pub baud: u32,
    pub data_bits: u8,
    /// 0 none, 1 odd, 2 even.
    pub parity: u8,
    pub stop_bits: u8,
}

/// `mf_cfg_ac_dimmer_t` fields. Powers are Q16 fractions of the full power of a resistive load.
#[derive(Debug, Clone, Copy)]
pub struct AcDimmerCfg {
    pub gate_pin: u8,
    pub zc_pin: u8,
    /// 0 none, 1 up, 2 down.
    pub zc_pull: u8,
    pub inverted: bool,
    pub link_ep: u16,
    pub min_power: u16,
    /// 0 = 65535.
    pub max_power: u16,
    /// 0 = 400 ms.
    pub ramp_ms: u16,
    pub zc_offset_us: i16,
    pub boost_ms: u16,
    /// 0 = 30 %.
    pub boost_power: u16,
}

impl BusConfig {
    fn new(bus_id: u8, kind: BusKind, fields: &[&[u8]]) -> Self {
        Self {
            bus_id,
            kind,
            cfg: fields.concat(),
        }
    }

    pub fn gpio_in(bus_id: u8, pin: u8, pull: u8, active_low: bool, debounce_ms: u16) -> Self {
        let head = [pin, pull, active_low.into(), 0];
        Self::new(
            bus_id,
            BusKind::GpioIn,
            &[&head, &debounce_ms.to_le_bytes()],
        )
    }

    pub fn gpio_out(
        bus_id: u8,
        pin: u8,
        initial_level: bool,
        open_drain: bool,
        inverted: bool,
    ) -> Self {
        let cfg = [
            pin,
            initial_level.into(),
            open_drain.into(),
            inverted.into(),
        ];
        Self::new(bus_id, BusKind::GpioOut, &[&cfg])
    }

    pub fn i2c(bus_id: u8, sda: u8, scl: u8, freq_hz: u32, clock_stretch_ms: u16) -> Self {
        let fields: [&[u8]; 4] = [
            &[sda, scl, 0xFF, 0],
            &freq_hz.to_le_bytes(),
            &clock_stretch_ms.to_le_bytes(),
            &[0, 0],
        ];
        Self::new(bus_id, BusKind::I2c, &fields)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pwm(
        bus_id: u8,
        pin: u8,
        channel: u8,
        timer: u8,
        resolution_bits: u8,
        freq_hz: u32,
        inverted: bool,
        link_ep: u16,
    ) -> Self {
        let fields: [&[u8]; 4] = [
            &[pin, channel, timer, resolution_bits],
            &freq_hz.to_le_bytes(),
            &[inverted.into()],
            &link_ep.to_le_bytes(),
        ];
        Self::new(bus_id, BusKind::Pwm, &fields)
    }

    pub fn adc(bus_id: u8, pin: u8, atten: u8) -> Self {
        Self::new(bus_id, BusKind::Adc, &[&[pin, atten]])
    }

    pub fn uart(bus_id: u8, u: UartCfg) -> Self {
        let fields: [&[u8]; 4] = [
            &[1, u.tx, u.rx, 0xFF],
            &u.baud.to_le_bytes(),
            &[u.data_bits, u.parity, u.stop_bits, 0],
            &[0, 0],
        ];
        Self::new(bus_id, BusKind::Uart, &fields)
    }

    pub fn rmt_tx(bus_id: u8, pin: u8) -> Self {
        Self::new(bus_id, BusKind::RmtTx, &[&[pin], &[0; 8]])
    }

    /// `color_order`: 0 = GRB (WS2812), 1 = RGB.
    pub fn rmt_led(bus_id: u8, pin: u8, color_order: u8, led_count: u16) -> Self {
        let fields: [&[u8]; 2] = [&[pin, color_order], &led_count.to_le_bytes()];
        Self::new(bus_id, BusKind::RmtLed, &fields)
    }

    pub fn ac_dimmer(bus_id: u8, d: AcDimmerCfg) -> Self {
        let fields: [&[u8]; 8] = [
            &[d.gate_pin, d.zc_pin, d.zc_pull, d.inverted.into()],
            &d.link_ep.to_le_bytes(),
            &d.min_power.to_le_bytes(),
            &d.max_power.to_le_bytes(),
            &d.ramp_ms.to_le_bytes(),
            &d.zc_offset_us.to_le_bytes(),
            &d.boost_ms.to_le_bytes(),
            &d.boost_power.to_le_bytes(),
        ];
        Self::new(bus_id, BusKind::AcDimmer, &fields)
    }
}

/// Section 1 (`config`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigSection {
    pub endpoints: Vec<EndpointConfig>,
    pub buses: Vec<BusConfig>,
}

fn malformed(what: &'static str, msg: impl Into<String>) -> BundleError {
    BundleError::Malformed(what, msg.into())
}

impl ConfigSection {
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        const W: &str = "config";
        let ep_count =
            u16::try_from(self.endpoints.len()).map_err(|_| malformed(W, "too many endpoints"))?;
        let bus_count =
            u16::try_from(self.buses.len()).map_err(|_| malformed(W, "too many buses"))?;
        let mut out = Vec::new();
        out.extend(ep_count.to_le_bytes());
        out.extend(bus_count.to_le_bytes());
        for ep in &self.endpoints {
            out.extend(ep.local_id.to_le_bytes());
            out.extend(ep.device_type_id.to_le_bytes());
            for (field, s) in [("slug", &ep.slug), ("name", &ep.name)] {
                out.push(u8::try_from(s.len()).map_err(|_| {
                    malformed(W, format!("{field} `{s}` is longer than 255 bytes"))
                })?);
                out.extend(s.as_bytes());
            }
            out.push(u8::try_from(ep.cluster_ids.len()).map_err(|_| {
                malformed(W, format!("endpoint `{}` has too many clusters", ep.slug))
            })?);
            for id in &ep.cluster_ids {
                out.extend(id.to_le_bytes());
            }
        }
        for bus in &self.buses {
            out.extend([bus.bus_id, bus.kind as u8, bus.cfg.len() as u8]);
            out.extend(&bus.cfg);
        }
        Ok(out)
    }
}

/// One 8-byte `mf_route_entry_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteEntry {
    pub source_id: u16,
    pub source_kind: SourceKind,
    /// `matter_attr`: 1 + index of the watched cluster in the endpoint's `cluster_ids`. Other kinds: 0.
    pub cluster: u8,
    pub handler_id: u16,
    pub param: u16,
}

/// Section 2 (`routes`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutesSection {
    pub routes: Vec<RouteEntry>,
}

impl RoutesSection {
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let n =
            u16::try_from(self.routes.len()).map_err(|_| malformed("routes", "too many routes"))?;
        let mut out = n.to_le_bytes().to_vec();
        for r in &self.routes {
            out.extend(r.source_id.to_le_bytes());
            out.extend([r.source_kind as u8, r.cluster]);
            out.extend(r.handler_id.to_le_bytes());
            out.extend(r.param.to_le_bytes());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_section_layout_is_byte_exact() {
        let cfg = ConfigSection {
            endpoints: vec![EndpointConfig {
                local_id: 1,
                device_type_id: 0x0100,
                slug: "a".into(),
                name: "Bc".into(),
                cluster_ids: vec![6, 8],
            }],
            buses: vec![BusConfig::gpio_out(3, 8, true, false, false)],
        };
        let expected: Vec<u8> = vec![
            1, 0, 1, 0, // endpoint_count, bus_count
            1, 0, 0x00, 0x01, // local_id, device_type_id
            1, b'a', // slug
            2, b'B', b'c', // name
            2, 6, 0, 0, 0, 8, 0, 0, 0, // clusters
            3, 2, 4, 8, 1, 0, 0, // bus: id, kind, cfg_len, mf_cfg_gpio_out_t
        ];
        assert_eq!(cfg.encode().unwrap(), expected);
    }

    /// Byte for byte the `mf_cfg_*_t` of mf_hal.h.
    #[test]
    fn bus_structs_are_byte_exact() {
        let uart = UartCfg {
            tx: 16,
            rx: 17,
            baud: 9600,
            data_bits: 8,
            parity: 2,
            stop_bits: 1,
        };
        let dimmer = AcDimmerCfg {
            gate_pin: 18,
            zc_pin: 19,
            zc_pull: 1,
            inverted: true,
            link_ep: 0x0102,
            min_power: 0x1234,
            max_power: 0xF332,
            ramp_ms: 400,
            zc_offset_us: -100,
            boost_ms: 300,
            boost_power: 0x4CCD,
        };
        #[rustfmt::skip]
        let cases: [(BusConfig, u8, &[u8]); 9] = [
            (BusConfig::gpio_in(1, 9, 1, true, 30), 1, &[9, 1, 1, 0, 30, 0]),
            (BusConfig::gpio_out(1, 8, false, true, false), 2, &[8, 0, 1, 0]),
            (BusConfig::i2c(1, 6, 7, 400_000, 150), 3, &[6, 7, 0xFF, 0, 0x80, 0x1A, 0x06, 0x00, 150, 0, 0, 0]),
            (BusConfig::pwm(1, 5, 2, 1, 13, 5_000, true, 0x0102), 4, &[5, 2, 1, 13, 0x88, 0x13, 0, 0, 1, 0x02, 0x01]),
            (BusConfig::adc(1, 2, 4), 5, &[2, 4]),
            (BusConfig::uart(1, uart), 6, &[1, 16, 17, 0xFF, 0x80, 0x25, 0, 0, 8, 2, 1, 0, 0, 0]),
            (BusConfig::rmt_tx(1, 4), 7, &[4, 0, 0, 0, 0, 0, 0, 0, 0]),
            (BusConfig::rmt_led(1, 21, 0, 60), 8, &[21, 0, 60, 0]),
            (BusConfig::ac_dimmer(1, dimmer), 9, &[
                18, 19, 1, 1, // gate_pin, zc_pin, zc_pull, inverted
                0x02, 0x01, // link_ep
                0x34, 0x12, // min_power
                0x32, 0xF3, // max_power
                0x90, 0x01, // ramp_ms
                0x9C, 0xFF, // zc_offset_us
                0x2C, 0x01, // boost_ms
                0xCD, 0x4C, // boost_power
            ]),
        ];
        for (bus, kind, cfg) in cases {
            assert_eq!((bus.kind as u8, &*bus.cfg), (kind, cfg), "{:?}", bus.kind);
        }
    }

    #[test]
    fn route_entries_are_8_bytes() {
        let routes = RoutesSection {
            routes: vec![RouteEntry {
                source_id: 0x0102,
                source_kind: SourceKind::MatterAttr,
                cluster: 7,
                handler_id: 0x0304,
                param: 0x0506,
            }],
        };
        let bytes = routes.encode().unwrap();
        assert_eq!(bytes, [1, 0, 0x02, 0x01, 2, 7, 0x04, 0x03, 0x06, 0x05]);
    }
}
