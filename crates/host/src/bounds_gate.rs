//! Domain-agnostic declarative numeric-bounds and readback verification gate (#595).
//!
//! Any plugin driving physical or external actuators (power supplies, thermal chambers, motor
//! controllers, etc.) can bind its output actions to project-declared numeric bounds and
//! post-action readback checks without encoding domain units or hardware semantics in the host.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// A closed finite numeric interval `[min, max]`.
///
/// Deserializes either from a non-negative scalar `max` (interpreted as `[0, max]` for compact
/// single-sided limits) or an explicit `{"min": ..., "max": ...}` object for signed ranges.
/// Serializes back as a scalar `max` when `min == 0.0` for wire compatibility.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NumericBound {
    pub min: f64,
    pub max: f64,
}

impl NumericBound {
    pub fn zero_to(max: f64) -> Result<Self> {
        ensure!(
            max.is_finite() && max >= 0.0,
            "a limit must be a number of at least 0"
        );
        Ok(Self { min: 0.0, max })
    }

    pub fn range(min: f64, max: f64) -> Result<Self> {
        ensure!(
            min.is_finite() && max.is_finite(),
            "limit min and max must be finite numbers"
        );
        ensure!(min <= max, "limit min ({min}) must not exceed max ({max})");
        Ok(Self { min, max })
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.min.is_finite() && self.max.is_finite(),
            "a limit must be a finite number"
        );
        ensure!(
            self.min <= self.max,
            "limit min ({}) must not exceed max ({})",
            self.min,
            self.max
        );
        Ok(())
    }

    pub fn contains(&self, value: f64) -> bool {
        value.is_finite() && value >= self.min && value <= self.max
    }

    /// Human-readable Chinese bound clause for confirmation prompts.
    pub fn prompt_label(&self) -> String {
        if self.min == 0.0 {
            format!("上限 {}", self.max)
        } else {
            format!("范围 {}～{}", self.min, self.max)
        }
    }
}

impl fmt::Display for NumericBound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} to {}", self.min, self.max)
    }
}

#[derive(Deserialize)]
#[serde(
    untagged,
    deny_unknown_fields,
    expecting = "a limit is a number, or {\"min\": …, \"max\": …} and nothing else"
)]
enum BoundWire {
    Scalar(f64),
    Range { min: f64, max: f64 },
}

impl<'de> Deserialize<'de> for NumericBound {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        match BoundWire::deserialize(deserializer)? {
            BoundWire::Scalar(max) => Ok(Self { min: 0.0, max }),
            BoundWire::Range { min, max } => Ok(Self { min, max }),
        }
    }
}

impl Serialize for NumericBound {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        if self.min == 0.0 {
            serializer.serialize_f64(self.max)
        } else {
            #[derive(Serialize)]
            struct RangeWire {
                min: f64,
                max: f64,
            }
            RangeWire {
                min: self.min,
                max: self.max,
            }
            .serialize(serializer)
        }
    }
}

/// Allowed discrepancy between a requested numeric value and the target's reported readback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReadbackTolerance {
    pub absolute: f64,
    pub relative: f64,
}

impl Default for ReadbackTolerance {
    fn default() -> Self {
        Self {
            absolute: 0.002,
            relative: 0.001,
        }
    }
}

impl ReadbackTolerance {
    pub fn max_error(&self, asked: f64) -> f64 {
        self.absolute.max(asked.abs() * self.relative)
    }
}

/// Why a proposed set of numeric values failed declarative bounds verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundError {
    /// Required/unexpected quantity keys did not match the declared policy.
    KeyMismatch(String),
    /// One or more values exceeded the declared numeric interval.
    OutOfBounds(String),
}

/// Verify that `asked` supplies values for exactly `bounds` (or is empty when `expect_empty`)
/// and that every value falls inside its declared `[min, max]` interval.
pub fn check_values(
    target_label: &str,
    action: &str,
    policy_source: &str,
    asked: &BTreeMap<String, f64>,
    bounds: &BTreeMap<String, NumericBound>,
    expect_empty: bool,
) -> std::result::Result<(), BoundError> {
    let wanted: Vec<&String> = if expect_empty {
        Vec::new()
    } else {
        bounds.keys().collect()
    };
    if !asked.keys().eq(wanted.iter().copied()) {
        let names = if wanted.is_empty() {
            "none".to_owned()
        } else {
            wanted
                .iter()
                .map(|k| k.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Err(BoundError::KeyMismatch(format!(
            "{target_label} {action} needs values for exactly: {names}"
        )));
    }
    for (quantity, &value) in asked {
        let bound = bounds[quantity];
        if !bound.contains(value) {
            return Err(BoundError::OutOfBounds(format!(
                "{target_label}: {quantity} = {value} is outside {bound}, the limit in {policy_source}. Only the person changes that limit"
            )));
        }
    }
    Ok(())
}

/// Verify that every numeric quantity in `asked` is echoed in `readback["values"]` within
/// `tolerance`.
pub fn check_readback_values(
    asked: &BTreeMap<String, f64>,
    readback: &Value,
    tolerance: ReadbackTolerance,
) -> Result<()> {
    for (quantity, &target) in asked {
        let read = readback
            .get("values")
            .and_then(|v| v.get(quantity))
            .and_then(Value::as_f64)
            .with_context(|| format!("the readback has no number for {quantity}"))?;
        if !read.is_finite() {
            bail!("{quantity} readback is not finite");
        }
        let max_err = tolerance.max_error(target);
        ensure!(
            (read - target).abs() <= max_err,
            "{quantity} reads back {read}, asked for {target}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scalar_and_signed_range_bounds_round_trip_and_enforce_intervals() {
        let scalar: NumericBound = serde_json::from_value(json!(5.0)).unwrap();
        assert_eq!(scalar, NumericBound { min: 0.0, max: 5.0 });
        assert_eq!(serde_json::to_value(scalar).unwrap(), json!(5.0));
        assert!(scalar.contains(0.0));
        assert!(scalar.contains(5.0));
        assert!(!scalar.contains(-0.01));
        assert!(!scalar.contains(5.01));
        assert!(!scalar.contains(f64::NAN));
        assert_eq!(scalar.prompt_label(), "上限 5");

        let signed: NumericBound =
            serde_json::from_value(json!({ "min": -40.0, "max": 85.0 })).unwrap();
        assert_eq!(
            signed,
            NumericBound {
                min: -40.0,
                max: 85.0
            }
        );
        assert_eq!(
            serde_json::to_value(signed).unwrap(),
            json!({ "min": -40.0, "max": 85.0 })
        );
        // A mistyped or unknown restriction must not vanish: the limit is refused.
        for wrong in [
            json!({ "min": -5, "max": 5, "maxx": 3 }),
            json!({ "max": 5 }),
            json!("5"),
        ] {
            let err = serde_json::from_value::<NumericBound>(wrong).unwrap_err();
            assert!(err.to_string().contains("a limit is a number"), "{err}");
        }
        assert!(signed.contains(-40.0));
        assert!(signed.contains(25.0));
        assert!(!signed.contains(-41.0));
        assert!(!signed.contains(86.0));
        assert_eq!(signed.prompt_label(), "范围 -40～85");

        let inverted: NumericBound =
            serde_json::from_value(json!({ "min": 10.0, "max": 5.0 })).unwrap();
        assert!(inverted.validate().is_err());
    }

    #[test]
    fn check_values_enforces_exact_keys_and_bounds() {
        let bounds = BTreeMap::from([
            (
                "temp_C".to_owned(),
                NumericBound::range(-40.0, 85.0).unwrap(),
            ),
            ("rpm".to_owned(), NumericBound::zero_to(3000.0).unwrap()),
        ]);
        let ok = BTreeMap::from([("temp_C".to_owned(), -20.0), ("rpm".to_owned(), 1500.0)]);
        check_values("chamber/Z1", "set", "policy.json", &ok, &bounds, false).unwrap();

        let missing = BTreeMap::from([("temp_C".to_owned(), 25.0)]);
        assert!(matches!(
            check_values("chamber/Z1", "set", "policy.json", &missing, &bounds, false),
            Err(BoundError::KeyMismatch(_))
        ));

        let too_cold = BTreeMap::from([("temp_C".to_owned(), -50.0), ("rpm".to_owned(), 100.0)]);
        assert!(matches!(
            check_values("chamber/Z1", "set", "policy.json", &too_cold, &bounds, false),
            Err(BoundError::OutOfBounds(msg)) if msg.contains("-40 to 85")
        ));

        assert!(
            check_values(
                "chamber/Z1",
                "off",
                "policy.json",
                &BTreeMap::new(),
                &bounds,
                true
            )
            .is_ok()
        );
        assert!(matches!(
            check_values("chamber/Z1", "off", "policy.json", &ok, &bounds, true),
            Err(BoundError::KeyMismatch(_))
        ));
    }

    #[test]
    fn check_readback_values_uses_absolute_and_relative_tolerance() {
        let asked = BTreeMap::from([
            ("torque_Nm".to_owned(), -10.0),
            ("voltage_V".to_owned(), 3.3),
        ]);
        let tol = ReadbackTolerance::default();
        check_readback_values(
            &asked,
            &json!({ "values": { "torque_Nm": -10.009, "voltage_V": 3.303 } }),
            tol,
        )
        .unwrap();
        assert!(
            check_readback_values(
                &asked,
                &json!({ "values": { "torque_Nm": -10.05, "voltage_V": 3.3 } }),
                tol,
            )
            .is_err()
        );
        assert!(
            check_readback_values(&asked, &json!({ "values": { "torque_Nm": -10.0 } }), tol)
                .is_err()
        );
    }
}
