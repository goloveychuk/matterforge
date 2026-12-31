//! Pins of the boards that can drive AC dimmers, copied from `packages/sdk/src/boards.ts` (`tests/pipeline.rs` compares
//! the two). The SDK checks pins first; this copy catches IRs of the embedded SDK and hand-made ones.

/// GPIO and what it is wired to.
type Functions = &'static [(u8, &'static str)];

pub(crate) struct BoardPins {
    chip: &'static str,
    /// GPIOs a device may use.
    gpio: &'static [u8],
    /// GPIOs that exist on the chip but are unusable on the board.
    reserved: Functions,
    strapping: Functions,
    /// USB, console UART and on-board LED.
    shared: Functions,
}

const BOARDS: [BoardPins; 2] = [
    BoardPins {
        chip: "esp32c6",
        gpio: &[
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
        ],
        reserved: &[
            (24, "SPI flash (SPICS0)"),
            (25, "SPI flash (SPIQ)"),
            (26, "SPI flash (SPIWP)"),
            (27, "SPI flash (VDD_SPI)"),
            (28, "SPI flash (SPIHD)"),
            (29, "SPI flash (SPICLK)"),
            (30, "SPI flash (SPID)"),
        ],
        strapping: &[
            (4, "MTMS"),
            (5, "MTDI"),
            (8, "boot mode (on-board RGB LED)"),
            (9, "BOOT button"),
            (15, "JTAG source"),
        ],
        shared: &[
            (8, "on-board WS2812 RGB LED"),
            (12, "USB D-"),
            (13, "USB D+"),
            (16, "UART0 TX (console)"),
            (17, "UART0 RX (console)"),
        ],
    },
    BoardPins {
        chip: "esp32h2",
        gpio: &[0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12, 22, 23, 24, 25, 26, 27],
        reserved: &[
            (6, "not bonded out (SiP flash)"),
            (7, "not bonded out (SiP flash)"),
            (13, "32.768 kHz crystal (XTAL_32K_P)"),
            (14, "32.768 kHz crystal (XTAL_32K_N)"),
            (15, "SPI flash (in package)"),
            (16, "SPI flash (in package)"),
            (17, "SPI flash (in package)"),
            (18, "SPI flash (in package)"),
            (19, "SPI flash (in package)"),
            (20, "SPI flash (in package)"),
            (21, "SPI flash (in package)"),
        ],
        strapping: &[
            (2, "MTMS"),
            (3, "MTDO"),
            (8, "boot mode (on-board RGB LED)"),
            (9, "BOOT button"),
            (25, "JTAG source"),
        ],
        shared: &[
            (8, "on-board WS2812 RGB LED"),
            (23, "UART0 RX (console)"),
            (24, "UART0 TX (console)"),
            (26, "USB D-"),
            (27, "USB D+"),
        ],
    },
];

fn function(pins: Functions, pin: u8) -> Option<&'static str> {
    pins.iter().find(|(p, _)| *p == pin).map(|(_, what)| *what)
}

impl BoardPins {
    /// By board ID, whose first part names the chip (`esp32c6-devkit`). Without a board the chip is an ESP32-C6, as in
    /// the CLI.
    pub(crate) fn of(board: &str) -> Option<&'static Self> {
        let chip = match board.split('-').next() {
            None | Some("") => "esp32c6",
            Some(chip) => chip,
        };
        BOARDS.iter().find(|b| b.chip.eq_ignore_ascii_case(chip))
    }

    /// Why no bus can use `pin`.
    pub(crate) fn unusable(&self, pin: u8) -> Option<String> {
        match function(self.reserved, pin) {
            Some(what) => Some(format!("is reserved ({what})")),
            None if !self.gpio.contains(&pin) => Some("does not exist".into()),
            None => None,
        }
    }

    /// Why `pin` must not drive the gate of a TRIAC: whatever turns the gate on during reset switches the mains.
    pub(crate) fn unsafe_gate(&self, pin: u8, inverted: bool) -> Option<String> {
        self.unusable(pin).or_else(|| {
            let what = match function(self.strapping, pin) {
                Some(what) => format!("is a strapping pin ({what})"),
                None => format!("is also wired to the {}", function(self.shared, pin)?),
            };
            let on = if inverted { "low" } else { "high" };
            Some(format!(
                "{what} and can be {on} during reset, which would switch the mains lamp on"
            ))
        })
    }

    /// A few pins that can drive a gate, e.g. `GPIO20, GPIO21, GPIO22, GPIO23`.
    pub(crate) fn gate_examples(&self) -> String {
        let safe: Vec<String> = self
            .gpio
            .iter()
            .filter(|pin| self.unsafe_gate(**pin, false).is_none())
            .map(|pin| format!("GPIO{pin}"))
            .collect();
        safe[safe.len().saturating_sub(4)..].join(", ")
    }
}
