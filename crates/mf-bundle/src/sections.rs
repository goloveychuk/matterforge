//! Section 1 (`config`) and Section 2 (`routes`) encoders/decoders (`DESIGN.md §2.2`).

use crate::{BundleError, Result};

/// `mf_bus_kind_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

impl BusKind {
    pub const ALL: [BusKind; 9] = [
        BusKind::GpioIn,
        BusKind::GpioOut,
        BusKind::I2c,
        BusKind::Pwm,
        BusKind::Adc,
        BusKind::Uart,
        BusKind::RmtTx,
        BusKind::RmtLed,
        BusKind::AcDimmer,
    ];

    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|k| *k as u8 == v)
    }

    /// IR spelling (`"gpio_in"`, `"i2c"`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            BusKind::GpioIn => "gpio_in",
            BusKind::GpioOut => "gpio_out",
            BusKind::I2c => "i2c",
            BusKind::Pwm => "pwm",
            BusKind::Adc => "adc",
            BusKind::Uart => "uart",
            BusKind::RmtTx => "rmt_tx",
            BusKind::RmtLed => "rmt_led",
            BusKind::AcDimmer => "ac_dimmer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Size of the kind-specific fixed `cfg` struct (`firmware/core/components/hal_bridge/include/mf_hal.h`).
    pub fn cfg_len(self) -> usize {
        match self {
            BusKind::GpioIn => 6,
            BusKind::GpioOut => 4,
            BusKind::I2c => 12,
            BusKind::Pwm => 11,
            BusKind::Adc => 2,
            BusKind::Uart => 14,
            BusKind::RmtTx => 9,
            BusKind::RmtLed => 4,
            BusKind::AcDimmer => 18,
        }
    }
}

/// `mf_route_source_kind_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SourceKind {
    GpioClick = 1,
    MatterAttr = 2,
    TimerInterval = 3,
    UartFrame = 4,
    DriverPoll = 5,
}

impl SourceKind {
    pub const ALL: [SourceKind; 5] = [
        SourceKind::GpioClick,
        SourceKind::MatterAttr,
        SourceKind::TimerInterval,
        SourceKind::UartFrame,
        SourceKind::DriverPoll,
    ];

    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|k| *k as u8 == v)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::GpioClick => "gpio_click",
            SourceKind::MatterAttr => "matter_attr",
            SourceKind::TimerInterval => "timer_interval",
            SourceKind::UartFrame => "uart_frame",
            SourceKind::DriverPoll => "driver_poll",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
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
/// | `pwm`      | 11 | `u8 pin, u8 channel, u8 timer, u8 resolution_bits, u32 freq_hz, u8 inverted, u16 link_ep` (9 bytes without `link_ep` in older bundles) |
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

/// `mf_cfg_uart_t` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UartCfg {
    pub port: u8,
    pub tx: u8,
    pub rx: u8,
    /// RS-485 DE/RE pin, `0xFF` = plain UART.
    pub de_re: u8,
    pub baud: u32,
    pub data_bits: u8,
    /// 0 none, 1 odd, 2 even.
    pub parity: u8,
    pub stop_bits: u8,
    pub frame_gap_ms: u8,
    pub rx_buf: u16,
}

/// `mf_cfg_ac_dimmer_t` fields. Powers are Q16 fractions of the full power of a resistive load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    pub fn gpio_in(bus_id: u8, pin: u8, pull: u8, active_low: bool, debounce_ms: u16) -> Self {
        let mut cfg = vec![pin, pull, active_low as u8, 0];
        cfg.extend_from_slice(&debounce_ms.to_le_bytes());
        Self {
            bus_id,
            kind: BusKind::GpioIn,
            cfg,
        }
    }

    pub fn gpio_out(
        bus_id: u8,
        pin: u8,
        initial_level: bool,
        open_drain: bool,
        inverted: bool,
    ) -> Self {
        Self {
            bus_id,
            kind: BusKind::GpioOut,
            cfg: vec![pin, initial_level as u8, open_drain as u8, inverted as u8],
        }
    }

    pub fn i2c(bus_id: u8, sda: u8, scl: u8, freq_hz: u32, clock_stretch_ms: u16) -> Self {
        Self::i2c_full(bus_id, sda, scl, 0xFF, false, freq_hz, clock_stretch_ms, 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn i2c_full(
        bus_id: u8,
        sda: u8,
        scl: u8,
        port: u8,
        internal_pullup: bool,
        freq_hz: u32,
        clock_stretch_ms: u16,
        timeout_ms: u16,
    ) -> Self {
        let mut cfg = vec![sda, scl, port, internal_pullup as u8];
        cfg.extend_from_slice(&freq_hz.to_le_bytes());
        cfg.extend_from_slice(&clock_stretch_ms.to_le_bytes());
        cfg.extend_from_slice(&timeout_ms.to_le_bytes());
        Self {
            bus_id,
            kind: BusKind::I2c,
            cfg,
        }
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
        let mut cfg = vec![pin, channel, timer, resolution_bits];
        cfg.extend_from_slice(&freq_hz.to_le_bytes());
        cfg.push(inverted as u8);
        cfg.extend_from_slice(&link_ep.to_le_bytes());
        Self {
            bus_id,
            kind: BusKind::Pwm,
            cfg,
        }
    }

    /// `atten`: 0 = default (12 dB), 1 = 0 dB, 2 = 2.5 dB, 3 = 6 dB, 4 = 12 dB.
    pub fn adc(bus_id: u8, pin: u8, atten: u8) -> Self {
        Self {
            bus_id,
            kind: BusKind::Adc,
            cfg: vec![pin, atten],
        }
    }

    pub fn uart(bus_id: u8, u: UartCfg) -> Self {
        let mut cfg = vec![u.port, u.tx, u.rx, u.de_re];
        cfg.extend_from_slice(&u.baud.to_le_bytes());
        cfg.extend_from_slice(&[u.data_bits, u.parity, u.stop_bits, u.frame_gap_ms]);
        cfg.extend_from_slice(&u.rx_buf.to_le_bytes());
        Self {
            bus_id,
            kind: BusKind::Uart,
            cfg,
        }
    }

    pub fn rmt_tx(bus_id: u8, pin: u8, carrier_hz: u32, carrier_duty_pct: u8) -> Self {
        let mut cfg = vec![pin, 0, 0, 0];
        cfg.extend_from_slice(&carrier_hz.to_le_bytes());
        cfg.push(carrier_duty_pct);
        Self {
            bus_id,
            kind: BusKind::RmtTx,
            cfg,
        }
    }

    /// `color_order`: 0 = GRB (WS2812), 1 = RGB.
    pub fn rmt_led(bus_id: u8, pin: u8, color_order: u8, led_count: u16) -> Self {
        let mut cfg = vec![pin, color_order];
        cfg.extend_from_slice(&led_count.to_le_bytes());
        Self {
            bus_id,
            kind: BusKind::RmtLed,
            cfg,
        }
    }

    pub fn ac_dimmer(bus_id: u8, d: AcDimmerCfg) -> Self {
        let mut cfg = vec![d.gate_pin, d.zc_pin, d.zc_pull, d.inverted as u8];
        for v in [d.link_ep, d.min_power, d.max_power, d.ramp_ms] {
            cfg.extend_from_slice(&v.to_le_bytes());
        }
        cfg.extend_from_slice(&d.zc_offset_us.to_le_bytes());
        cfg.extend_from_slice(&d.boost_ms.to_le_bytes());
        cfg.extend_from_slice(&d.boost_power.to_le_bytes());
        Self {
            bus_id,
            kind: BusKind::AcDimmer,
            cfg,
        }
    }

    /// Human-readable rendering of the kind-specific struct (for `matterforge info`). Like the firmware, it reads
    /// the missing tail of a shorter blob (written before a field was appended) as zeros.
    pub fn describe(&self) -> String {
        if self.cfg.is_empty() || self.cfg.len() > self.kind.cfg_len() {
            return format!("{} cfg={:02x?}", self.kind.as_str(), self.cfg);
        }
        let mut c = self.cfg.clone();
        c.resize(self.kind.cfg_len(), 0);
        let pull = |v: u8| *["none", "up", "down"].get(v as usize).unwrap_or(&"?");
        let link = |ep: u16| match ep {
            0 => String::new(),
            ep => format!(" linked to endpoint {ep}"),
        };
        let u16_at = |o: usize| u16::from_le_bytes([c[o], c[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes(c[o..o + 4].try_into().unwrap());
        match self.kind {
            BusKind::GpioIn => format!(
                "gpio_in pin={} pull={} active_low={} debounce={}ms",
                c[0],
                pull(c[1]),
                c[2] != 0,
                u16_at(4)
            ),
            BusKind::GpioOut => {
                format!(
                    "gpio_out pin={} initial={} open_drain={} inverted={}",
                    c[0],
                    c[1],
                    c[2] != 0,
                    c[3] != 0
                )
            }
            BusKind::I2c => format!(
                "i2c sda={} scl={} port={} pullup={} freq={}Hz stretch={}ms timeout={}ms",
                c[0],
                c[1],
                c[2],
                c[3] != 0,
                u32_at(4),
                u16_at(8),
                u16_at(10)
            ),
            BusKind::Pwm => format!(
                "pwm pin={} channel={} timer={} res={}bit freq={}Hz inverted={}{}",
                c[0],
                c[1],
                c[2],
                c[3],
                u32_at(4),
                c[8] != 0,
                link(u16_at(9))
            ),
            BusKind::Adc => format!(
                "adc pin={} atten={}",
                c[0],
                ["12dB(default)", "0dB", "2.5dB", "6dB", "12dB"]
                    .get(c[1] as usize)
                    .unwrap_or(&"?")
            ),
            BusKind::Uart => format!(
                "uart port={} tx={} rx={} baud={} {}{}{}",
                c[0],
                c[1],
                c[2],
                u32_at(4),
                if c[8] == 0 { 8 } else { c[8] },
                ["N", "O", "E"].get(c[9] as usize).unwrap_or(&"?"),
                if c[10] == 0 { 1 } else { c[10] }
            ),
            BusKind::RmtTx => format!("rmt_tx pin={} carrier={}Hz duty={}%", c[0], u32_at(4), c[8]),
            BusKind::RmtLed => format!(
                "rmt_led pin={} order={} count={}",
                c[0],
                if c[1] == 1 { "RGB" } else { "GRB" },
                u16_at(2)
            ),
            BusKind::AcDimmer => {
                let or = |v: u16, default: u16| if v == 0 { default } else { v };
                let pct = |q16: u16| f64::from(q16) * 100.0 / 65535.0;
                format!(
                    "ac_dimmer gate={} zero_cross={} pull={} inverted={} power={:.1}..{:.1}% ramp={}ms offset={}us boost={}{}",
                    c[0],
                    c[1],
                    pull(c[2]),
                    c[3] != 0,
                    pct(u16_at(6)),
                    pct(or(u16_at(8), 65535)),
                    or(u16_at(10), 400),
                    u16_at(12) as i16,
                    match u16_at(14) {
                        0 => "none".into(),
                        ms => format!("{ms}ms@{:.1}%", pct(or(u16_at(16), 19661))),
                    },
                    link(u16_at(4))
                )
            }
        }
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

fn short_str(what: &'static str, field: &str, s: &str) -> Result<u8> {
    u8::try_from(s.len())
        .map_err(|_| malformed(what, format!("{field} `{s}` is longer than 255 bytes")))
}

impl ConfigSection {
    pub fn encode(&self) -> Result<Vec<u8>> {
        const W: &str = "config";
        let ep_count =
            u16::try_from(self.endpoints.len()).map_err(|_| malformed(W, "too many endpoints"))?;
        let bus_count =
            u16::try_from(self.buses.len()).map_err(|_| malformed(W, "too many buses"))?;
        let mut out = Vec::new();
        out.extend_from_slice(&ep_count.to_le_bytes());
        out.extend_from_slice(&bus_count.to_le_bytes());
        for ep in &self.endpoints {
            out.extend_from_slice(&ep.local_id.to_le_bytes());
            out.extend_from_slice(&ep.device_type_id.to_le_bytes());
            out.push(short_str(W, "slug", &ep.slug)?);
            out.extend_from_slice(ep.slug.as_bytes());
            out.push(short_str(W, "name", &ep.name)?);
            out.extend_from_slice(ep.name.as_bytes());
            let n = u8::try_from(ep.cluster_ids.len()).map_err(|_| {
                malformed(W, format!("endpoint `{}` has too many clusters", ep.slug))
            })?;
            out.push(n);
            for id in &ep.cluster_ids {
                out.extend_from_slice(&id.to_le_bytes());
            }
        }
        for bus in &self.buses {
            out.push(bus.bus_id);
            out.push(bus.kind as u8);
            let n = u8::try_from(bus.cfg.len())
                .map_err(|_| malformed(W, "bus cfg longer than 255 bytes"))?;
            out.push(n);
            out.extend_from_slice(&bus.cfg);
        }
        Ok(out)
    }

    pub fn decode(b: &[u8]) -> Result<Self> {
        let mut r = Reader::new("config", b);
        let ep_count = r.u16()?;
        let bus_count = r.u16()?;
        let mut endpoints = Vec::with_capacity(ep_count as usize);
        for _ in 0..ep_count {
            let local_id = r.u16()?;
            let device_type_id = r.u16()?;
            let slug = r.str8()?;
            let name = r.str8()?;
            let n = r.u8()?;
            let mut cluster_ids = Vec::with_capacity(n as usize);
            for _ in 0..n {
                cluster_ids.push(r.u32()?);
            }
            endpoints.push(EndpointConfig {
                local_id,
                device_type_id,
                slug,
                name,
                cluster_ids,
            });
        }
        let mut buses = Vec::with_capacity(bus_count as usize);
        for _ in 0..bus_count {
            let bus_id = r.u8()?;
            let kind_raw = r.u8()?;
            let kind = BusKind::from_u8(kind_raw)
                .ok_or_else(|| malformed("config", format!("unknown bus kind {kind_raw}")))?;
            let n = r.u8()? as usize;
            let cfg = r.bytes(n)?.to_vec();
            buses.push(BusConfig { bus_id, kind, cfg });
        }
        r.finish()?;
        Ok(Self { endpoints, buses })
    }
}

/// One 8-byte `mf_route_entry_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteEntry {
    pub source_id: u16,
    pub source_kind: SourceKind,
    /// `matter_attr`: 1 + index of the watched cluster in the endpoint's `cluster_ids`. Bundles from before this field
    /// have 0, as other kinds do.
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
    pub fn encode(&self) -> Result<Vec<u8>> {
        let n =
            u16::try_from(self.routes.len()).map_err(|_| malformed("routes", "too many routes"))?;
        let mut out = Vec::with_capacity(2 + 8 * self.routes.len());
        out.extend_from_slice(&n.to_le_bytes());
        for r in &self.routes {
            out.extend_from_slice(&r.source_id.to_le_bytes());
            out.push(r.source_kind as u8);
            out.push(r.cluster);
            out.extend_from_slice(&r.handler_id.to_le_bytes());
            out.extend_from_slice(&r.param.to_le_bytes());
        }
        Ok(out)
    }

    pub fn decode(b: &[u8]) -> Result<Self> {
        let mut r = Reader::new("routes", b);
        let n = r.u16()?;
        let mut routes = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let source_id = r.u16()?;
            let kind_raw = r.u8()?;
            let source_kind = SourceKind::from_u8(kind_raw)
                .ok_or_else(|| malformed("routes", format!("unknown source kind {kind_raw}")))?;
            let cluster = r.u8()?;
            let handler_id = r.u16()?;
            let param = r.u16()?;
            routes.push(RouteEntry {
                source_id,
                source_kind,
                cluster,
                handler_id,
                param,
            });
        }
        r.finish()?;
        Ok(Self { routes })
    }
}

struct Reader<'a> {
    what: &'static str,
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(what: &'static str, b: &'a [u8]) -> Self {
        Self { what, b, pos: 0 }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.b.len() {
            return Err(malformed(
                self.what,
                format!("truncated at offset {}", self.pos),
            ));
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }

    fn str8(&mut self) -> Result<String> {
        let n = self.u8()? as usize;
        let what = self.what;
        String::from_utf8(self.bytes(n)?.to_vec())
            .map_err(|_| malformed(what, "invalid UTF-8 string"))
    }

    fn finish(self) -> Result<()> {
        if self.pos != self.b.len() {
            return Err(malformed(
                self.what,
                format!("{} trailing bytes", self.b.len() - self.pos),
            ));
        }
        Ok(())
    }
}
