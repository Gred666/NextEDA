//! Read-only host observations. These are not adapter input or gate authorizations.
use crate::rpc::wire_strings;
use crate::{Id, Object};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::HashSet;
use ts_rs::TS;

wire_strings!(EdaCapabilitiesMethod { Method = "eda/capabilities" });
wire_strings!(TransactionLevel { Native = "native", Emulated = "emulated", None = "none" });

/// A single active adapter. Its transaction strategy never replaces independent readback.
#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EdaCapabilities {
    pub adapter_id: Id,
    pub adapter_version: Id,
    pub transaction_level: TransactionLevel,
    // UTC timestamp of the host's last detection, distinct from a cached probe's time.
    pub detected_at: Id,
    #[ts(as = "EdaConnection")]
    pub client: Object<EdaConnection>,
}

/// Disconnected responses may describe declarations, never presence or prior successes.
#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "connection", rename_all = "camelCase", deny_unknown_fields)]
pub enum EdaConnection {
    NotFound {
        #[serde(deserialize_with = "unique_keys")]
        #[ts(as = "Vec<CapabilityDeclaration>")]
        declarations: Vec<Object<CapabilityDeclaration>>,
    },
    Disconnected {
        name: Id,
        reason: Id,
        #[serde(deserialize_with = "unique_keys")]
        #[ts(as = "Vec<CapabilityDeclaration>")]
        declarations: Vec<Object<CapabilityDeclaration>>,
    },
    Connected {
        name: Id,
        build: Id,
        #[serde(deserialize_with = "unique_keys")]
        #[ts(as = "Vec<ObservedCapability>")]
        capabilities: Vec<Object<ObservedCapability>>,
    },
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilityDeclaration {
    pub key: Id,
    // Source names and versions, not local filesystem paths or CLI output.
    pub source: Id,
    pub additional_sources: Vec<Id>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct ObservedCapability {
    #[ts(as = "CapabilityDeclaration")]
    pub declaration: Object<CapabilityDeclaration>,
    #[ts(as = "CapabilityObservation")]
    pub observation: Object<CapabilityObservation>,
}

impl AsRef<CapabilityDeclaration> for ObservedCapability {
    fn as_ref(&self) -> &CapabilityDeclaration {
        &self.declaration.0
    }
}

impl AsRef<CapabilityDeclaration> for CapabilityDeclaration {
    fn as_ref(&self) -> &CapabilityDeclaration {
        self
    }
}

// Duplicate rows could let two consumers pick opposite states for the same capability.
fn unique_keys<'de, D, T>(de: D) -> Result<Vec<Object<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + AsRef<CapabilityDeclaration>,
{
    let rows = Vec::<Object<T>>::deserialize(de)?;
    let mut keys = HashSet::new();
    for row in &rows {
        if !keys.insert(&row.0.as_ref().key) {
            return Err(de::Error::custom("duplicate capability key"));
        }
    }
    Ok(rows)
}

/// Presence is not evidence of correctness. Only a successful local probe carries `verified`.
#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum CapabilityObservation {
    Declared {
        reason: Id,
    },
    Present {
        #[ts(as = "IncompleteProbe")]
        probe: Object<IncompleteProbe>,
    },
    Verified {
        #[serde(rename = "verifiedAt")]
        verified_at: Id,
        scope: Id,
    },
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum IncompleteProbe {
    NotRun {},
    Failed {
        #[serde(rename = "failedAt")]
        failed_at: Id,
        reason: Id,
    },
}
