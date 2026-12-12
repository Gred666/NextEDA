mod support;

use anyhow::Result;
use nexteda_eda::{Attempt, Capabilities, CapabilityHost};
use nexteda_ir::CapabilityState;

#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn local_capabilities() -> Result<()> {
    support::with_fixture(|cli, state| {
        let mut host = CapabilityHost::default();
        let declared = Capabilities::declared();
        let present = host.inspect(cli)?;
        let start = std::time::Instant::now();
        let verified = host.verify(cli)?;
        eprintln!("probe: {:?}", start.elapsed());
        let start = std::time::Instant::now();
        let cached = host.inspect(cli)?;
        eprintln!("presence with cached result: {:?}", start.elapsed());
        assert_eq!(verified.build(), Some(cli.build()));
        assert!(matches!(present.attempt(), Attempt::NotRun));
        assert!(matches!(verified.attempt(), Attempt::Passed(_)));
        assert_eq!(cached.attempt(), verified.attempt());
        for key in ["read.nets", "write.place", "write.connect"] {
            assert_eq!(declared.state(key), Some(CapabilityState::Declared));
            assert_eq!(present.state(key), Some(CapabilityState::Present));
            assert_eq!(cached.state(key), Some(CapabilityState::Verified));
        }
        let log = std::fs::read_to_string(state.join("transactions.jsonl"))?;
        let events = log
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            events.iter().filter(|e| e["event"] == "beginEdit").count(),
            1
        );
        let edit = events.iter().find(|e| e["event"] == "beginEdit").unwrap();
        assert_eq!(
            edit["changes"][0],
            serde_json::to_value(support::resistor("R1"))?
        );
        let manifest = std::path::Path::new(edit["manifest"].as_str().unwrap());
        assert!(!manifest.parent().unwrap().try_exists()?);
        assert!(!state.join("session.json").exists());
        Ok(None)
    })
}
