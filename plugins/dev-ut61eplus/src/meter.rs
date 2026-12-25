//! What a frame says: the unit of its mode and range, the flags, and whether it is over range.
//! The table comes from public notes (`docs/UT61E+仪器插件.md` names them) and was checked
//! against the vendor's document on 2026-12-25 (厂家文档：已核对; modes page 5, ranges page 6,
//! flags page 8). That document gives no range table for LPF, duty cycle, continuity and diode.
//! No meter has been tried. A mode or range the
//! table does not list is `None`, never a guess.

use crate::frame::Frame;
use serde_json::{Value, json};

pub const AC_DC_VOLTS: u8 = 0x19;
/// A pictured level, not a number.
pub const NCV: u8 = 0x14;

/// What is measured and the unit, with its prefix, the display shows it in.
pub fn unit(mode: u8, range: u8) -> Option<(&'static str, &'static str)> {
    let index = usize::from(range.checked_sub(0x30)?);
    let pick = |quantity, units: &[&'static str]| units.get(index).map(|u| (quantity, *u));
    const VOLTS: [&str; 4] = ["V"; 4];
    match mode {
        0x00 => pick("ac_voltage", &VOLTS),
        0x02 => pick("dc_voltage", &VOLTS),
        0x12 if index == 0 => Some(("hfe", "")),
        0x18 => pick("ac_voltage_low_pass", &VOLTS),
        AC_DC_VOLTS => pick("ac_dc_voltage", &VOLTS),
        0x01 => pick("ac_voltage", &["mV"]),
        0x03 => pick("dc_voltage", &["mV"]),
        0x04 => pick(
            "frequency",
            &["Hz", "Hz", "kHz", "kHz", "kHz", "MHz", "MHz", "MHz"],
        ),
        0x05 => pick("duty_cycle", &["%"]),
        0x06 => pick("resistance", &["Ω", "kΩ", "kΩ", "kΩ", "MΩ", "MΩ", "MΩ"]),
        0x07 => pick("continuity_resistance", &["Ω"]),
        0x08 => pick("diode_voltage", &["V"]),
        0x09 => pick(
            "capacitance",
            &["nF", "nF", "µF", "µF", "µF", "mF", "mF", "mF"],
        ),
        0x0C => pick("dc_current", &["µA", "µA"]),
        0x0D => pick("ac_current", &["µA", "µA"]),
        0x0E => pick("dc_current", &["mA", "mA"]),
        0x0F => pick("ac_current", &["mA", "mA"]),
        // Index 0 has not been seen on this model.
        0x10 if index == 1 => Some(("dc_current", "A")),
        0x11 if index == 1 => Some(("ac_current", "A")),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub rel: bool,
    pub hold: bool,
    pub min: bool,
    pub max: bool,
    pub high_voltage: bool,
    pub low_battery: bool,
    pub manual_range: bool,
    pub auto_power_off: bool,
    pub bar_negative: bool,
    pub peak_min: bool,
    pub peak_max: bool,
    /// Only in AC+DC mode: this frame is the AC part.
    pub ac_part: bool,
}

impl Flags {
    pub fn of(frame: &Frame) -> Self {
        // Each flag byte comes as `0x30` plus four bits.
        let bit = |byte: usize, bit: u8| {
            frame
                .rest
                .get(2 + byte)
                .is_some_and(|b| b & 0x0F & bit != 0)
        };
        Self {
            rel: bit(0, 1),
            hold: bit(0, 2),
            min: bit(0, 4),
            max: bit(0, 8),
            high_voltage: bit(1, 1),
            low_battery: bit(1, 2),
            manual_range: bit(1, 4),
            auto_power_off: bit(1, 8),
            bar_negative: bit(2, 1),
            peak_min: bit(2, 2),
            peak_max: bit(2, 4),
            ac_part: frame.mode == AC_DC_VOLTS && bit(2, 8),
        }
    }

    /// What the number on the display is, when it is not the value at the probes now.
    pub fn not_current(self) -> Option<&'static str> {
        if self.min || self.max || self.peak_min || self.peak_max {
            Some("a stored MIN/MAX or peak value, not the value now")
        } else if self.hold {
            Some("a held (frozen) value, not the value now")
        } else if self.rel {
            Some("a difference from a stored value (REL)")
        } else {
            None
        }
    }

    pub fn json(self) -> Value {
        json!({
            "rel": self.rel, "hold": self.hold, "min": self.min, "max": self.max,
            "highVoltage": self.high_voltage, "lowBattery": self.low_battery,
            "manualRange": self.manual_range, "autoPowerOff": self.auto_power_off,
            "barNegative": self.bar_negative, "peakMin": self.peak_min, "peakMax": self.peak_max,
            "acPart": self.ac_part,
        })
    }
}

/// `OL`, `.OL`, `O.L`, `- OL.` and the like: over range. `Some(true)` when negative.
pub fn over_range(display: &str) -> Option<bool> {
    let text: String = display
        .chars()
        .filter(|c| !matches!(c, ' ' | '.'))
        .collect();
    match text.as_str() {
        "OL" => Some(false),
        "-OL" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_mode_and_range_has_its_unit_and_nothing_else_has_one() {
        let table: [(u8, &[&str]); 19] = [
            (0x00, &["V", "V", "V", "V"]),
            (0x01, &["mV"]),
            (0x02, &["V", "V", "V", "V"]),
            (0x03, &["mV"]),
            (
                0x04,
                &["Hz", "Hz", "kHz", "kHz", "kHz", "MHz", "MHz", "MHz"],
            ),
            (0x05, &["%"]),
            (0x06, &["Ω", "kΩ", "kΩ", "kΩ", "MΩ", "MΩ", "MΩ"]),
            (0x07, &["Ω"]),
            (0x08, &["V"]),
            (0x09, &["nF", "nF", "µF", "µF", "µF", "mF", "mF", "mF"]),
            (0x0C, &["µA", "µA"]),
            (0x0D, &["µA", "µA"]),
            (0x0E, &["mA", "mA"]),
            (0x0F, &["mA", "mA"]),
            (0x10, &["?", "A"]),
            (0x11, &["?", "A"]),
            (0x12, &[""]),
            (0x18, &["V", "V", "V", "V"]),
            (0x19, &["V", "V", "V", "V"]),
        ];
        for mode in 0..=0xFF_u8 {
            let listed = table.iter().find(|(m, _)| *m == mode).map(|(_, u)| *u);
            for range in 0..=0xFF_u8 {
                let expected = range
                    .checked_sub(0x30)
                    .and_then(|i| listed?.get(usize::from(i)))
                    .filter(|u| **u != "?");
                assert_eq!(
                    unit(mode, range).map(|(_, u)| u),
                    expected.copied(),
                    "mode {mode:#04x} range {range:#04x}"
                );
            }
        }
    }

    #[test]
    fn over_range_is_written_several_ways() {
        for text in ["OL.", ".OL", "O.L", "OL"] {
            assert_eq!(over_range(text), Some(false), "{text}");
        }
        assert_eq!(over_range("- OL."), Some(true));
        for text in ["0.1", "-0.10", "L", "O", "1OL"] {
            assert_eq!(over_range(text), None, "{text}");
        }
    }

    #[test]
    fn flags_are_the_low_four_bits_of_three_bytes() {
        let frame = |mode, flags: [u8; 3]| Frame {
            mode,
            range: 0x30,
            display: "1".into(),
            rest: [&[0, 0][..], &flags].concat(),
        };
        assert_eq!(Flags::of(&frame(2, [0x30; 3])), Flags::default());
        for (byte, bit, name) in [
            (0, 1, "rel"),
            (0, 2, "hold"),
            (0, 4, "min"),
            (0, 8, "max"),
            (1, 1, "highVoltage"),
            (1, 2, "lowBattery"),
            (1, 4, "manualRange"),
            (1, 8, "autoPowerOff"),
            (2, 1, "barNegative"),
            (2, 2, "peakMin"),
            (2, 4, "peakMax"),
        ] {
            let mut flags = [0x30; 3];
            flags[byte] |= bit;
            let set = Flags::of(&frame(2, flags)).json();
            let on: Vec<&String> = set
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, v)| **v == true)
                .map(|(k, _)| k)
                .collect();
            assert_eq!(on, [name]);
        }
        assert!(Flags::of(&frame(AC_DC_VOLTS, [0x30, 0x30, 0x38])).ac_part);
        assert!(!Flags::of(&frame(2, [0x30, 0x30, 0x38])).ac_part);
    }
}
