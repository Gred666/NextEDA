//! What one checked read saw, and of which files.
use crate::{Adapter, Project};
use anyhow::{Result, ensure};
use serde_json::Value;

/// Never serialize this to a client. The host must check access separately on each request.
pub struct Observation {
    revision: String,
    digest: String,
    raw: Value,
}

impl Adapter<'_> {
    /// Read once, including normal session, target and disk checks.
    pub fn observe(&mut self, project: &Project) -> Result<Observation> {
        let raw = self.read(project)?;
        self.observed(project, raw)
    }

    /// Bind a snapshot that was just read and checked to the project it came from.
    pub(crate) fn observed(&self, project: &Project, raw: Value) -> Result<Observation> {
        Observation::new(&project.target, project.revision()?, self.build(), raw)
    }
}

impl Observation {
    fn new(target: &Value, revision: String, build: &str, raw: Value) -> Result<Self> {
        // The editor's ID of a project is the hash of its folder's path, and every call gets a copy
        // in a folder of its own.
        let mut documents = target.clone();
        if let Some(target) = documents.as_object_mut() {
            target.remove("projectId");
        }
        let digest = nexteda_plugin_sdk::canonical_sha256(&(
            "jlceda.read.v1",
            documents,
            &revision,
            build,
            &raw,
        ))?;
        let known = |key: &str| target[key].as_str().is_some_and(|s| !s.trim().is_empty());
        ensure!(
            ["projectId", "page", "pcb"].into_iter().all(known) && !build.is_empty(),
            "missing observation provenance"
        );
        Ok(Self {
            revision,
            digest,
            raw,
        })
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Content and provenance, not a lease, freshness proof or unique event ID.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub(crate) fn raw(&self) -> &Value {
        &self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_digest_is_of_documents_revision_build_and_content_wherever_the_folder_is() {
        let target = json!({"projectId":"private-project", "page":"p1", "pcb":"pcb1"});
        let raw = json!({"parts":{}, "placements":{}});
        let digest = |target: &Value, revision: &str, build: &str, raw: &Value| {
            Observation::new(target, revision.into(), build, raw.clone()).map(|o| o.digest)
        };
        let base = digest(&target, "r1", "build", &raw).unwrap();
        assert_eq!(digest(&target, "r1", "build", &raw).unwrap(), base);
        for key in ["projectId", "page", "pcb"] {
            let mut other = target.clone();
            other[key] = json!("different");
            // A copy of the project elsewhere reads the same.
            let same = digest(&other, "r1", "build", &raw).unwrap() == base;
            assert_eq!(same, key == "projectId");
            other[key] = Value::Null;
            assert!(digest(&other, "r1", "build", &raw).is_err());
        }
        let mut more = raw.clone();
        more["vias"] = json!({});
        for changed in [
            digest(&target, "r2", "build", &raw),
            digest(&target, "r1", "new", &raw),
            digest(&target, "r1", "build", &more),
        ] {
            assert_ne!(changed.unwrap(), base);
        }
    }
}
