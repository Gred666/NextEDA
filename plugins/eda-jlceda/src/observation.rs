//! Local, historical evidence from one checked v1 read. Not an edit handle or an IR snapshot.
use crate::{Adapter, Project};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::fmt;

/// Exact designator in the two returned inventories. Not proof of identity or of an edit.
#[derive(Debug, PartialEq, Eq)]
pub enum Presence {
    Neither,
    SchematicOnly,
    PcbOnly,
    Both,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ObservationTarget {
    pub project_id: String,
    pub page_id: String,
    pub pcb_id: String,
}

/// Never serialize this to a client. The host must check access separately on each request.
pub struct Observation {
    target: ObservationTarget,
    build: String,
    revision: String,
    digest: String,
    operation: Option<String>,
    raw: Value,
}

impl Adapter {
    /// Read once, including normal session, target and disk checks. Queries do no I/O.
    pub fn observe(&mut self, project: &Project) -> Result<Observation> {
        let raw = self.read(project)?;
        self.observed(project, raw)
    }

    /// Bind a snapshot that was just read and checked to the project it came from.
    pub(crate) fn observed(&self, project: &Project, raw: Value) -> Result<Observation> {
        Observation::new(&project.target, project.revision()?, self.build(), raw)
    }
}

// anyhow::Error can carry the typed observation without formatting any of its contents.
impl fmt::Debug for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observation").finish_non_exhaustive()
    }
}

impl fmt::Display for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.operation.is_some() {
            f.write_str("edit unconfirmed; ")?;
        }
        f.write_str("checked readback available for inspection")
    }
}

impl Observation {
    fn new(target: &Value, revision: String, build: &str, raw: Value) -> Result<Self> {
        ensure!(
            !revision.trim().is_empty() && !build.trim().is_empty(),
            "missing observation provenance"
        );
        let id = |key: &str| {
            target[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .context("missing observation target")
        };
        let identity = ObservationTarget {
            project_id: id("projectId")?,
            page_id: id("page")?,
            pcb_id: id("pcb")?,
        };
        let digest = nexteda_plugin_sdk::canonical_sha256(&(
            "jlceda.read.v1",
            target,
            &revision,
            build,
            &raw,
        ))?;
        Ok(Self {
            target: identity,
            build: build.to_owned(),
            revision,
            digest,
            operation: None,
            raw,
        })
    }

    pub(crate) fn attach(
        error: anyhow::Error,
        project: &Project,
        build: &str,
        op: &str,
        raw: Value,
    ) -> anyhow::Error {
        let observation = project
            .revision()
            .and_then(|revision| Self::new(&project.target, revision, build, raw));
        match observation {
            Ok(mut observed) => {
                observed.operation = Some(op.to_owned());
                error.context(observed)
            }
            Err(e) => error.context(format!("cannot bind edit readback: {e:#}")),
        }
    }

    pub fn target(&self) -> &ObservationTarget {
        &self.target
    }
    pub fn build(&self) -> &str {
        &self.build
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    /// Content and provenance, not a lease, freshness proof or unique event ID.
    pub fn digest(&self) -> &str {
        &self.digest
    }
    /// Correlates a failed edit with its local journal. None for an explicit read.
    pub fn operation(&self) -> Option<&str> {
        self.operation.as_deref()
    }

    /// Borrow the raw checked snapshot internally so MCP read handlers avoid redundant CLI reads.
    pub(crate) fn raw(&self) -> &Value {
        &self.raw
    }

    /// Case-sensitive lookup. `Neither` means absent from these two tables, not “never written”.
    pub fn presence(&self, designator: &str) -> Result<Presence> {
        ensure!(
            !designator.is_empty() && designator.trim() == designator,
            "invalid designator"
        );
        let listed = |name: &str| -> Result<bool> {
            let table = self.raw[name]
                .as_object()
                .context("inventory unavailable")?;
            let Some(row) = table.get(designator) else {
                return Ok(false);
            };
            ensure!(
                row["id"].as_str().is_some_and(|id| !id.trim().is_empty()),
                "missing native ID"
            );
            Ok(true)
        };
        Ok(match (listed("parts")?, listed("placements")?) {
            (false, false) => Presence::Neither,
            (true, false) => Presence::SchematicOnly,
            (false, true) => Presence::PcbOnly,
            (true, true) => Presence::Both,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target() -> Value {
        json!({"projectId":"private-project", "page":"p1", "pcb":"pcb1"})
    }

    fn read(raw: Value) -> Observation {
        Observation::new(&target(), "r1".into(), "build", raw).unwrap()
    }

    #[test]
    fn inspect_the_two_sides_without_joining_them() -> Result<()> {
        let observed = read(json!({
            "parts":{"R1":{"id":"s1"},"R2":{"id":"s2"}},
            "placements":{"R2":{"id":"b2"},"R3":{"id":"b3"}}
        }));
        assert_eq!(observed.presence("R1")?, Presence::SchematicOnly);
        assert_eq!(observed.presence("R2")?, Presence::Both);
        assert_eq!(observed.presence("R3")?, Presence::PcbOnly);
        assert_eq!(observed.presence("R17")?, Presence::Neither);
        assert_eq!(observed.presence("r1")?, Presence::Neither);
        assert!(observed.operation().is_none());
        for invalid in ["", " ", "R1 "] {
            assert!(observed.presence(invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn missing_is_not_empty_and_unreadable_is_not_absent() {
        for raw in [
            Value::Null,
            json!({"parts":{}}),
            json!({"parts":[], "placements":{}}),
            json!({"parts":{"R1":null},"placements":{}}),
            json!({"parts":{},"placements":{"R1":{"id":" "}}}),
        ] {
            assert!(read(raw).presence("R1").is_err());
        }
    }

    #[test]
    fn empty_tables_do_not_erase_target_revision_or_other_native_data() {
        let empty = json!({"parts":{}, "placements":{}});
        let base = read(empty.clone());
        assert_eq!(base.digest(), read(empty.clone()).digest());
        for key in ["projectId", "page", "pcb"] {
            let mut other = target();
            other[key] = json!("different");
            let changed = Observation::new(&other, "r1".into(), "build", empty.clone()).unwrap();
            assert_ne!(base.digest(), changed.digest());
            other[key] = Value::Null;
            assert!(Observation::new(&other, "r1".into(), "build", empty.clone()).is_err());
        }
        for (revision, build) in [("r2", "build"), ("r1", "new")] {
            let changed =
                Observation::new(&target(), revision.into(), build, empty.clone()).unwrap();
            assert_ne!(base.digest(), changed.digest());
        }
        assert!(Observation::new(&target(), String::new(), "build", empty.clone()).is_err());
        let mut more = empty;
        more["vias"] = json!({"private-via":{"x":1}});
        let mut observed = read(more);
        assert_ne!(base.digest(), observed.digest());
        observed.operation = Some("private-op".into());
        assert!(observed.to_string().starts_with("edit unconfirmed"));
        let error = anyhow::anyhow!("original failure")
            .context(observed)
            .context("apply failed");
        assert!(error.downcast_ref::<Observation>().is_some());
        let rendered = format!("{error:#} {error:?}");
        assert!(rendered.contains("original failure"));
        assert!(!rendered.contains("private-"));

        // Verify #184 + #207 error-chain composition: OutcomeUnknown wraps Observation without
        // hiding either downcast or leaking private payload into PortFailure.
        let wrapped = crate::actions::uncertain(error);
        let Some(crate::types::AdapterError::OutcomeUnknown(failure)) =
            wrapped.downcast_ref::<crate::types::AdapterError>()
        else {
            panic!("expected OutcomeUnknown: {wrapped:#}");
        };
        assert_eq!(failure.operation, crate::types::AdapterOperation::Apply);
        assert!(!failure.message.contains("private-"));
        assert_eq!(
            wrapped
                .downcast_ref::<Observation>()
                .and_then(Observation::operation),
            Some("private-op")
        );
    }
}
