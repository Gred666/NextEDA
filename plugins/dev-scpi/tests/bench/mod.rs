//! The plugin's calls with a connection as the host keeps one (`nexteda-device`), without the host.

use nexteda_device::Session;
use nexteda_plugin_sdk::RUN_DIR_META_KEY;
use nexteda_plugin_sdk::instrument::{DEVICE_METHOD, INSTRUMENT_META_KEY, InstrumentCall};
use nexteda_plugin_sdk::server::Call;
use serde_json::{Value, json};
use std::path::Path;

/// Runs `body` as a tool call that names the instrument at `named.device`.
pub fn with_call<T>(
    named: &InstrumentCall,
    run_dir: &Path,
    body: impl FnOnce(&mut Call) -> T,
) -> T {
    let mut session = Session::new(&named.device, run_dir);
    let mut host = |method: &str, wants: Vec<Value>| {
        assert_eq!(method, DEVICE_METHOD);
        let answer = |mut want: Value| {
            want.as_object_mut().unwrap().remove("call");
            session.answer(want).map(|got| json!(got))
        };
        wants.into_iter().map(answer).collect()
    };
    let meta = json!({ INSTRUMENT_META_KEY: named, RUN_DIR_META_KEY: run_dir });
    body(&mut Call::new(meta, &mut host))
}
