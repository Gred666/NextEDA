//! Host-owned, in-process conformance check for the built-in client's M1 fixture.
use crate::{Adapter, Change, Endpoint};
use anyhow::{Context, Result, ensure};
use nexteda_ir::{CapabilityState, PartIdentity, SupplierRef};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::SystemTime;

static BASELINE: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../templates/v1/capabilities.json"))
        .expect("built-in M1 declarations")
});

/// Never accepted from the adapter, a journal or an earlier application run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    NotRun,
    Passed(SystemTime),
    Failed(SystemTime, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Runtime {
    executable: PathBuf,
    build: String,
    endpoint: String,
}

/// The adapter, templates and probe are compiled together. No disk cache survives a change.
#[derive(Default)]
pub struct CapabilityHost {
    last: Option<(Runtime, Attempt)>,
}

#[derive(Debug)]
pub struct Capabilities {
    runtime: Option<Runtime>,
    attempt: Attempt,
}

impl Capabilities {
    pub fn declared() -> Self {
        Self {
            runtime: None,
            attempt: Attempt::NotRun,
        }
    }

    pub fn build(&self) -> Option<&str> {
        self.runtime.as_ref().map(|r| r.build.as_str())
    }

    pub fn attempt(&self) -> &Attempt {
        &self.attempt
    }

    /// The fixture is all-or-nothing. It says nothing about other operations or designs.
    pub fn state(&self, capability: &str) -> Option<CapabilityState> {
        BASELINE["declarations"]
            .get(capability)?
            .as_array()?
            .first()?;
        // A new generated declaration does not extend the scope of this probe.
        if !matches!(capability, "read.nets" | "write.place" | "write.connect") {
            return Some(CapabilityState::Declared);
        }
        Some(match (&self.runtime, &self.attempt) {
            (None, _) => CapabilityState::Declared,
            (Some(_), Attempt::Passed(_)) => CapabilityState::Verified,
            _ => CapabilityState::Present,
        })
    }
}

impl CapabilityHost {
    /// Refresh presence without opening or changing a project.
    pub fn inspect(&mut self, cli: &mut Adapter) -> Result<Capabilities> {
        self.observe(runtime(cli))
    }

    fn observe(&mut self, current: Result<Runtime>) -> Result<Capabilities> {
        let previous = self.last.take();
        let current = current?;
        self.last = previous.filter(|(key, _)| key == &current);
        Ok(Capabilities {
            runtime: Some(current),
            attempt: self
                .last
                .as_ref()
                .map_or(Attempt::NotRun, |(_, a)| a.clone()),
        })
    }

    /// Explicitly run a write probe on a new disposable project, never on the user's board.
    /// Failure retains the project and its journal for diagnosis, not an earlier success.
    pub fn verify(&mut self, cli: &mut Adapter) -> Result<Capabilities> {
        self.last = None;
        let before = runtime(cli)?;
        let result = fixture(cli);
        let after = runtime(cli).and_then(|current| {
            ensure!(before == current, "client changed during capability probe");
            Ok(current)
        });
        match (after, result) {
            (Ok(current), result) => self.finish(current, result),
            (Err(e), Ok(())) => Err(e),
            (Err(e), Err(probe)) => Err(probe.context(format!("runtime check also failed: {e:#}"))),
        }
    }

    fn finish(&mut self, current: Runtime, result: Result<()>) -> Result<Capabilities> {
        let now = SystemTime::now();
        let attempt = match &result {
            Ok(()) => Attempt::Passed(now),
            Err(e) => Attempt::Failed(now, format!("{e:#}")),
        };
        self.last = Some((current.clone(), attempt));
        result?;
        self.observe(Ok(current))
    }
}

fn runtime(cli: &mut Adapter) -> Result<Runtime> {
    ensure!(
        BASELINE["client"] == format!("JLCEDA Pro {}", cli.build()),
        "no matching capability declarations"
    );
    cli.confirm_runtime()?;
    Ok(Runtime {
        executable: cli.executable.clone(),
        build: cli.build.clone(),
        endpoint: cli.endpoint.clone(),
    })
}

fn fixture(cli: &mut Adapter) -> Result<()> {
    let place = |name: &str| Change::Place {
        designator: name.into(),
        part: PartIdentity {
            manufacturer: None,
            mpn: None,
            supplier_refs: [SupplierRef {
                supplier: "LCSC".into(),
                part: "C25804".into(),
            }]
            .into(),
        },
    };
    let link = Change::Connect {
        from: Endpoint {
            component: "R1".into(),
            pin: "2".into(),
        },
        to: Endpoint {
            component: "R2".into(),
            pin: "1".into(),
        },
        net: "M0_LINK".into(),
    };
    let scratch = cli.create()?;
    let manifest = scratch.working_manifest().to_owned();
    let project = cli
        .apply(scratch, &[place("R1"), place("R2"), link])
        .with_context(|| format!("probe write: {}", manifest.display()))?;
    cli.read(&project)
        .and_then(|snapshot| check_pair(&snapshot))
        .with_context(|| format!("probe readback: {}", manifest.display()))?;
    project.check(cli, true)?;
    ensure!(
        manifest.canonicalize()? == manifest,
        "scratch project path changed"
    );
    std::fs::remove_dir_all(manifest.parent().context("missing scratch directory")?)
        .with_context(|| format!("remove probe: {}", manifest.display()))?;
    Ok(())
}

fn check_pair(snapshot: &Value) -> Result<()> {
    let nets = json!({"M0_LINK":["R1.2", "R2.1"]});
    for key in ["nets", "pcbNets"] {
        ensure!(snapshot[key] == nets, "unexpected {key}");
    }
    for key in ["parts", "placements"] {
        let parts = snapshot[key].as_object().context("missing component map")?;
        ensure!(parts.len() == 2, "unexpected {key} count");
        let mut ids = std::collections::BTreeSet::new();
        for name in ["R1", "R2"] {
            let id = snapshot[key][name]["id"]
                .as_str()
                .context("missing component ID")?;
            ensure!(!id.is_empty() && ids.insert(id), "invalid {key} ID");
        }
    }
    // Independent golden geometry, not the write template's own expected snapshot.
    for (name, x) in [("R1", 220), ("R2", 300)] {
        let part = &snapshot["parts"][name];
        ensure!(part["supplier_part"] == "C25804", "wrong part {name}");
        ensure!(
            part["x"] == x && part["y"] == 200,
            "unexpected position of {name}"
        );
    }
    let wires = snapshot["wires"].as_object().context("missing wires")?;
    ensure!(
        wires.len() == 1
            && wires
                .values()
                .all(|w| w["net"] == "M0_LINK" && w["line"] == json!([240, 200, 280, 200])),
        "unexpected wires"
    );
    ensure!(snapshot["vias"] == json!({}), "unexpected vias");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use CapabilityState::*;

    fn pair() -> Value {
        let nets = json!({"M0_LINK":["R1.2", "R2.1"]});
        json!({"nets":nets,"pcbNets":nets,"vias":{},
            "parts":{"R1":{"id":"a","supplier_part":"C25804","x":220,"y":200},
                     "R2":{"id":"b","supplier_part":"C25804","x":300,"y":200}},
            "placements":{"R1":{"id":"p"},"R2":{"id":"q"}},
            "wires":{"w":{"net":"M0_LINK","line":[240,200,280,200]}}})
    }

    fn client() -> Runtime {
        Runtime {
            executable: "cli".into(),
            build: "4.1.123.e61f456f".into(),
            endpoint: "local".into(),
        }
    }

    #[test]
    fn stale_success_is_not_reused_after_changed_runtime_or_lost_connection() {
        let mut host = CapabilityHost::default();
        assert_eq!(Capabilities::declared().state("read.nets"), Some(Declared));
        assert_eq!(Capabilities::declared().state("unknown"), None);
        for changed in [
            Runtime {
                build: "4.1.123.other".into(),
                ..client()
            },
            Runtime {
                executable: "different".into(),
                ..client()
            },
            Runtime {
                endpoint: "other".into(),
                ..client()
            },
        ] {
            host.finish(client(), check_pair(&pair())).unwrap();
            assert_eq!(
                host.observe(Ok(client())).unwrap().state("read.nets"),
                Some(Verified)
            );
            assert_eq!(
                host.observe(Ok(changed)).unwrap().state("read.nets"),
                Some(Present)
            );
            assert_eq!(
                host.observe(Ok(client())).unwrap().attempt(),
                &Attempt::NotRun
            );
        }
        host.finish(client(), check_pair(&pair())).unwrap();
        assert!(host.observe(Err(anyhow::anyhow!("offline"))).is_err());
        assert_eq!(
            host.observe(Ok(client())).unwrap().attempt(),
            &Attempt::NotRun
        );
    }

    #[test]
    fn bad_or_incomplete_readback_replaces_previous_success() {
        for (path, value) in [
            ("/pcbNets/M0_LINK/0", json!("R1.1")),
            ("/nets", Value::Null),
            ("/parts/R1/x", json!(221)),
            ("/parts/R2/supplier_part", json!("C1")),
            ("/placements/R2/id", json!("p")),
            ("/wires/w/line/0", json!(241)),
            ("/vias", json!({"extra":{}})),
        ] {
            let mut host = CapabilityHost::default();
            host.finish(client(), check_pair(&pair())).unwrap();
            let mut bad = pair();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(host.finish(client(), check_pair(&bad)).is_err(), "{path}");
            let report = host.observe(Ok(client())).unwrap();
            assert!(matches!(report.attempt(), Attempt::Failed(_, _)));
            assert_eq!(report.state("write.place"), Some(Present));
        }
    }
}
