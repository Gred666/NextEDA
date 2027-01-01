//! A measurement that names the instrument call it came from (#296): the host fills the record with
//! what it saw of that call (which workbench instrument, which prototype, the hash of the raw
//! exchange) and with what the driver answered (identity, samples), not with what the model retells.

use crate::evidence_run::outputs_unchanged;
use crate::receipts::{Outcome, Receipts, load_result};
use crate::runs::parse_run_uri;
use crate::workspace::EvidenceInput;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::instrument::{DeviceUse, EXCHANGE_FILE};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeasurementInput {
    /// `nexteda://run/...` of the reading.
    pub run: String,
    /// Where the probes were, e.g. `TP3`.
    pub test_point: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Measurement {
    pub run: String,
    pub test_point: String,
    pub prototype: String,
    /// Its name in `workbench.json`, with the address and profile used.
    pub instrument: String,
    pub device: String,
    pub profile: String,
    pub identity: InstrumentIdentity,
    pub quantity: String,
    pub unit: String,
    pub samples: usize,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
    pub stddev: f64,
    /// Whether the samples agreed, by the driver's tolerance.
    pub stable: bool,
    /// Of the raw exchange in the run directory, as `nexteda-device` wrote it.
    pub exchange_sha256: String,
}

// Every number in a record comes from JSON, so there is no NaN to break reflexivity.
impl Eq for Measurement {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentIdentity {
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
}

impl Measurement {
    pub fn instrument_name(&self) -> String {
        let id = &self.identity;
        format!("{} {} SN {}", id.manufacturer, id.model, id.serial)
    }

    /// The object the conclusion rests on; a design change does not undo a reading of a prototype.
    pub fn unit_key(&self) -> String {
        format!("unit:{}:{}", self.prototype, self.test_point)
    }

    pub fn summary(&self) -> String {
        format!(
            "{} 均值 {} {}（{} 次，{}～{}，{}）",
            self.quantity,
            self.mean,
            self.unit,
            self.samples,
            self.min,
            self.max,
            if self.stable { "稳定" } else { "不稳定" }
        )
    }
}

/// Fill in `input` from the run its `measurement` names: the instrument and the test-point object,
/// when they were not given, and the record's `measurement`.
pub(crate) fn resolve(
    receipts: &Receipts,
    input: &mut EvidenceInput,
) -> Result<Option<Measurement>> {
    let Some(named) = &input.measurement else {
        return Ok(None);
    };
    ensure!(
        input.source == EvidenceSource::Measurement,
        "`measurement` names an instrument reading; leave it out unless source is \"measurement\""
    );
    let measured = from_run(receipts, named)?;
    input
        .instrument
        .get_or_insert_with(|| measured.instrument_name());
    let key = measured.unit_key();
    if !input.depends_on.iter().any(|k| k.trim() == key) {
        input.depends_on.push(key);
    }
    Ok(Some(measured))
}

fn from_run(receipts: &Receipts, named: &MeasurementInput) -> Result<Measurement> {
    let runs_root = receipts.runs_root();
    let test_point = named.test_point.trim();
    ensure!(
        !test_point.is_empty() && !test_point.contains(':'),
        "`measurement.testPoint` is where the probes were, such as TP3"
    );
    let run = parse_run_uri(&named.run)
        .context("`measurement.run` must be the nexteda://run/... link of an instrument reading")?;
    let uri = run.index_uri();
    let Some(read) = receipts.load(&run)? else {
        bail!("the host has no record of a plugin call {uri}; read the instrument again");
    };
    read.must_count()?;
    let receipt = read.receipt;
    let Some(call) = &receipt.instrument else {
        bail!("{uri} was not a reading of an instrument in workbench.json");
    };
    ensure!(
        receipt.outcome == Outcome::Ok,
        "the reading {uri} failed, so it is not a measurement"
    );
    outputs_unchanged(runs_root, &run, &receipt)?;
    let exchange = receipt
        .outputs
        .iter()
        .find(|o| o.path == EXCHANGE_FILE)
        .with_context(|| format!("{uri} kept no {EXCHANGE_FILE} of the raw exchange"))?;
    // Written next to the plugin's own files: only what went over the connection counts.
    let spoken = |used: &DeviceUse| {
        used.device == call.device && used.exchange_sha256.as_ref() == Some(&exchange.sha256)
    };
    ensure!(
        receipt.devices.iter().any(spoken),
        "{EXCHANGE_FILE} of {uri} is not what went over the connection to {}",
        call.device
    );
    let result = load_result(runs_root, &run, &receipt)?
        .with_context(|| format!("the answer of {uri} is no longer kept; read again"))?;
    let data = &result["structuredContent"];
    let missing = |what: &str| format!("the answer of {uri} has no {what}; it is not a reading");
    let text = |key: &str| -> Result<String> {
        Ok(data[key].as_str().with_context(|| missing(key))?.to_owned())
    };
    let number = |key: &str| data[key].as_f64().with_context(|| missing(key));
    Ok(Measurement {
        run: uri.clone(),
        test_point: test_point.to_owned(),
        prototype: call.prototype.clone(),
        instrument: call.id.clone(),
        device: call.device.clone(),
        profile: call.profile.clone(),
        identity: serde_json::from_value(data["identity"].clone())
            .with_context(|| missing("identity"))?,
        quantity: text("quantity")?,
        unit: text("unit")?,
        samples: data["samples"]
            .as_array()
            .filter(|s| !s.is_empty())
            .with_context(|| missing("samples"))?
            .len(),
        mean: number("mean")?,
        min: number("min")?,
        max: number("max")?,
        stddev: number("stddev")?,
        stable: data["stable"]
            .as_bool()
            .with_context(|| missing("stable"))?,
        exchange_sha256: exchange.sha256.clone(),
    })
}
