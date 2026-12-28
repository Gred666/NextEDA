//! Real WASI Preview 1 WebAssembly plugin tests (`#579`).
//!
//! Compiles minimal WAT modules on the fly (no extra rustc wasm32 target required in CI) and
//! verifies:
//! 1. Direct `wasm_runtime::run_wasi_with_io` execution and `nexteda-host wasm-exec` CLI.
//! 2. `nexteda-host plugin test <dir>` passing all checks for a `kind: "wasm"` plugin.
//! 3. End-to-end `nexteda-host mcp` hosting, elicitation tool pinning, and tool invocation for an
//!    installed `kind: "wasm"` plugin (with zero `--plugins` built-in directory).
//! 4. Security & resource isolation: CPU fuel cap (infinite loop), per-request newline fuel
//!    refresh, linear memory cap (`memory.grow` returns -1), zero host filesystem (`path_open` ->
//!    `ENOTCAPABLE`, `fd_read(3)`/`fd_write(3)`/`fd_prestat_get(3)` -> `EBADF`), zero host env
//!    (`environ_sizes_get` -> `0, 0`), zero network sockets (unlinked import rejected), and
//!    launch-time `contentSha256` tamper rejection.

use nexteda_host::compute_plugin_content_sha256;
use nexteda_host::user_plugins::{Installed, Source, StateFile, inspect_plugin};
use nexteda_host::wasm_runtime::{WasmConfig, run_wasi_with_io};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Minimal self-contained WASI Preview 1 MCP stdio server compiled from WAT.
/// Handles `initialize`, `notifications/initialized`, `tools/list`, `tools/call`, and unknown
/// methods (`-32601`), exiting cleanly on stdin EOF.
fn mcp_wasm_bytes() -> Vec<u8> {
    let prefix = r#"{"jsonrpc":"2.0","id":"#;
    let init_tail = r#","result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"wasm-ohm","version":"1.0.0"}}}"#;
    let list_tail = r#","result":{"tools":[{"name":"ohm_law","description":"Compute voltage V=I*R inside a zero-IO WASM sandbox.","inputSchema":{"type":"object","properties":{"current_ma":{"type":"integer"},"resistance_ohm":{"type":"integer"}},"required":["current_ma","resistance_ohm"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]}}"#;
    let call_tail = r#","result":{"content":[{"type":"text","text":"{\"voltage_mv\":3300,\"runtime\":\"wasmi-wasi\"}"}],"isError":false}}"#;
    let err_tail = r#","error":{"code":-32601,"message":"method not found"}}"#;

    let pat_id = r#""id":"#;
    let pat_init = r#""initialize""#;
    let pat_list = r#""tools/list""#;
    let pat_call = r#""tools/call""#;

    let escape = |s: &str| {
        let mut out = String::with_capacity(s.len() * 2);
        for b in s.bytes() {
            match b {
                b'"' => out.push_str(r#"\""#),
                b'\\' => out.push_str(r#"\\"#),
                _ => out.push(b as char),
            }
        }
        out
    };

    let wat = format!(
        r#"(module
  (import "wasi_snapshot_preview1" "fd_read"
    (func $fd_read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write"
    (func $fd_write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "proc_exit"
    (func $proc_exit (param i32)))

  (memory (export "memory") 1)

  ;; Static buffers at high offsets (>= 16384)
  (data (i32.const 16384) "{prefix}")
  (data (i32.const 17000) "{init_tail}")
  (data (i32.const 18000) "{list_tail}")
  (data (i32.const 19000) "{call_tail}")
  (data (i32.const 20000) "{err_tail}")
  (data (i32.const 21000) "{pat_id}")
  (data (i32.const 21032) "{pat_init}")
  (data (i32.const 21064) "{pat_list}")
  (data (i32.const 21096) "{pat_call}")

  ;; Copy `len` bytes from `src` to `dst`, returning `dst + len`.
  (func $copy (param $dst i32) (param $src i32) (param $len i32) (result i32)
    (local $i i32)
    (block $done
      (loop $loop
        (br_if $done (i32.ge_u (local.get $i) (local.get $len)))
        (i32.store8
          (i32.add (local.get $dst) (local.get $i))
          (i32.load8_u (i32.add (local.get $src) (local.get $i))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $loop)
      )
    )
    (i32.add (local.get $dst) (local.get $len))
  )

  ;; Return 1 if `hay[0..hay_len]` contains `ned[0..ned_len]`, else 0.
  (func $contains (param $hay i32) (param $hay_len i32) (param $ned i32) (param $ned_len i32) (result i32)
    (local $i i32)
    (local $j i32)
    (local $limit i32)
    (if (i32.gt_u (local.get $ned_len) (local.get $hay_len))
      (then (return (i32.const 0))))
    (local.set $limit (i32.sub (local.get $hay_len) (local.get $ned_len)))
    (block $outer_done
      (loop $outer
        (br_if $outer_done (i32.gt_u (local.get $i) (local.get $limit)))
        (local.set $j (i32.const 0))
        (block $mismatch
          (loop $inner
            (if (i32.ge_u (local.get $j) (local.get $ned_len))
              (then (return (i32.const 1))))
            (br_if $mismatch
              (i32.ne
                (i32.load8_u (i32.add (local.get $hay) (i32.add (local.get $i) (local.get $j))))
                (i32.load8_u (i32.add (local.get $ned) (local.get $j)))))
            (local.set $j (i32.add (local.get $j) (i32.const 1)))
            (br $inner)
          )
        )
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $outer)
      )
    )
    (i32.const 0)
  )

  ;; Find `"id":` in `line`, skip spaces, copy ASCII digits into `out_ptr`, return digit count.
  (func $extract_id (param $line i32) (param $line_len i32) (param $out i32) (result i32)
    (local $i i32)
    (local $j i32)
    (local $pos i32)
    (local $ch i32)
    (local $written i32)
    (local $pat_len i32)
    (local.set $pat_len (i32.const {pat_id_len}))
    (if (i32.lt_u (local.get $line_len) (local.get $pat_len))
      (then (return (i32.const 0))))
    (block $not_found
      (loop $scan
        (br_if $not_found
          (i32.gt_u (local.get $i) (i32.sub (local.get $line_len) (local.get $pat_len))))
        (local.set $j (i32.const 0))
        (block $next
          (loop $match
            (if (i32.ge_u (local.get $j) (local.get $pat_len))
              (then
                (local.set $pos (i32.add (local.get $i) (local.get $pat_len)))
                ;; skip spaces
                (block $digits
                  (loop $ws
                    (br_if $digits (i32.ge_u (local.get $pos) (local.get $line_len)))
                    (br_if $digits (i32.ne (i32.load8_u (i32.add (local.get $line) (local.get $pos))) (i32.const 32)))
                    (local.set $pos (i32.add (local.get $pos) (i32.const 1)))
                    (br $ws)
                  )
                )
                ;; copy digits 0..9 (48..57)
                (block $done_digits
                  (loop $dg
                    (br_if $done_digits (i32.ge_u (local.get $pos) (local.get $line_len)))
                    (local.set $ch (i32.load8_u (i32.add (local.get $line) (local.get $pos))))
                    (br_if $done_digits (i32.lt_u (local.get $ch) (i32.const 48)))
                    (br_if $done_digits (i32.gt_u (local.get $ch) (i32.const 57)))
                    (i32.store8 (i32.add (local.get $out) (local.get $written)) (local.get $ch))
                    (local.set $written (i32.add (local.get $written) (i32.const 1)))
                    (local.set $pos (i32.add (local.get $pos) (i32.const 1)))
                    (br $dg)
                  )
                )
                (return (local.get $written))
              ))
            (br_if $next
              (i32.ne
                (i32.load8_u (i32.add (local.get $line) (i32.add (local.get $i) (local.get $j))))
                (i32.load8_u (i32.add (i32.const 21000) (local.get $j)))))
            (local.set $j (i32.add (local.get $j) (i32.const 1)))
            (br $match)
          )
        )
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $scan)
      )
    )
    (i32.const 0)
  )

  (func (export "_start")
    (local $line_len i32)
    (local $ch i32)
    (local $out_end i32)
    (local $id_len i32)

    (block $eof
      (loop $read_loop
        ;; iovec at 0: ptr = 1024 + line_len, len = 1
        (i32.store (i32.const 0) (i32.add (i32.const 1024) (local.get $line_len)))
        (i32.store (i32.const 4) (i32.const 1))
        (i32.store (i32.const 8) (i32.const 0))
        (drop (call $fd_read (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 8)))
        (br_if $eof (i32.eqz (i32.load (i32.const 8))))
        (local.set $ch (i32.load8_u (i32.add (i32.const 1024) (local.get $line_len))))
        (if (i32.eq (local.get $ch) (i32.const 10))
          (then
            ;; Build response in 8192..
            (local.set $out_end (call $copy (i32.const 8192) (i32.const 16384) (i32.const {prefix_len})))
            (local.set $id_len (call $extract_id (i32.const 1024) (local.get $line_len) (local.get $out_end)))
            (if (i32.gt_u (local.get $id_len) (i32.const 0))
              (then
                (local.set $out_end (i32.add (local.get $out_end) (local.get $id_len)))
                (if (call $contains (i32.const 1024) (local.get $line_len) (i32.const 21032) (i32.const {pat_init_len}))
                  (then
                    (local.set $out_end (call $copy (local.get $out_end) (i32.const 17000) (i32.const {init_len}))))
                  (else
                    (if (call $contains (i32.const 1024) (local.get $line_len) (i32.const 21064) (i32.const {pat_list_len}))
                      (then
                        (local.set $out_end (call $copy (local.get $out_end) (i32.const 18000) (i32.const {list_len}))))
                      (else
                        (if (call $contains (i32.const 1024) (local.get $line_len) (i32.const 21096) (i32.const {pat_call_len}))
                          (then
                            (local.set $out_end (call $copy (local.get $out_end) (i32.const 19000) (i32.const {call_len}))))
                          (else
                            (local.set $out_end (call $copy (local.get $out_end) (i32.const 20000) (i32.const {err_len})))))))))
                ;; append '\n'
                (i32.store8 (local.get $out_end) (i32.const 10))
                (local.set $out_end (i32.add (local.get $out_end) (i32.const 1)))
                ;; fd_write(1, 8192, out_end - 8192)
                (i32.store (i32.const 0) (i32.const 8192))
                (i32.store (i32.const 4) (i32.sub (local.get $out_end) (i32.const 8192)))
                (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
              ))
            (local.set $line_len (i32.const 0))
          )
          (else
            (if (i32.lt_u (local.get $line_len) (i32.const 4000))
              (then (local.set $line_len (i32.add (local.get $line_len) (i32.const 1)))))
          )
        )
        (br $read_loop)
      )
    )
    (call $proc_exit (i32.const 0))
  )
)"#,
        prefix = escape(prefix),
        init_tail = escape(init_tail),
        list_tail = escape(list_tail),
        call_tail = escape(call_tail),
        err_tail = escape(err_tail),
        pat_id = escape(pat_id),
        pat_init = escape(pat_init),
        pat_list = escape(pat_list),
        pat_call = escape(pat_call),
        prefix_len = prefix.len(),
        init_len = init_tail.len(),
        list_len = list_tail.len(),
        call_len = call_tail.len(),
        err_len = err_tail.len(),
        pat_id_len = pat_id.len(),
        pat_init_len = pat_init.len(),
        pat_list_len = pat_list.len(),
        pat_call_len = pat_call.len(),
    );
    wat::parse_str(&wat).expect("compile MCP WAT module")
}

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn write_wasm_plugin(dir: &Path, id: &str, wasm: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("server.wasm"), wasm).unwrap();
    let files = vec!["server.wasm".to_owned()];
    let sha = compute_plugin_content_sha256(dir, &files).unwrap();
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "name": "WASM Ohm Calculator",
        "description": "Pure-compute WASI WASM plugin running inside wasmi.",
        "version": "1.0.0",
        "kind": "wasm",
        "license": "MIT",
        "entry": "server.wasm",
        "files": files,
        "contentSha256": sha,
        "permissions": {
            "filesystem": "none",
            "output": "none",
            "network": "none",
            "credentials": [],
            "externalBinary": []
        },
        "signature": { "publisher": "acme", "status": "unsigned" }
    });
    fs::write(
        dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

struct Host {
    child: Child,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
    id: u64,
}

impl Drop for Host {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

impl Host {
    fn start(root: &Path) -> Self {
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--readonly", "--project"])
            .arg(&project)
            .env("NEXTEDA_DATA_DIR", root.join("data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            lines,
            id: 0,
        }
    }

    fn send(&mut self, msg: &Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{msg}").unwrap();
        self.child.stdin.as_mut().unwrap().flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let line = self.lines.next().expect("host closed stdout").unwrap();
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg["method"] == "elicitation/create" {
                // Approve tool pinning card automatically in test harness.
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": { "action": "accept", "content": { "approve": true } }
                }));
                continue;
            }
            if msg["id"] == id {
                return msg;
            }
        }
    }
}

#[test]
fn wasm_mcp_server_runs_in_process_cli_plugin_test_and_host_mcp() {
    let wasm = mcp_wasm_bytes();

    // 1. Direct in-process `run_wasi_with_io` smoke test.
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ohm_law","arguments":{"current_ma":33,"resistance_ohm":100}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":4,"method":"unknown/method","params":{}}"#,
        "\n"
    );
    let out = SharedBuf::default();
    let err = SharedBuf::default();
    let code = run_wasi_with_io(
        &wasm,
        WasmConfig::default(),
        Cursor::new(input.as_bytes().to_vec()),
        out.clone(),
        err.clone(),
    )
    .unwrap();
    assert_eq!(code, 0);
    assert!(err.text().is_empty(), "unexpected stderr: {}", err.text());
    let replies: Vec<Value> = out
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "wasm-ohm");
    assert_eq!(replies[1]["id"], 2);
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "ohm_law");
    assert_eq!(replies[2]["id"], 3);
    assert!(
        replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("wasmi-wasi")
    );
    assert_eq!(replies[3]["id"], 4);
    assert_eq!(replies[3]["error"]["code"], -32601);

    // 2. `nexteda-host plugin test <dir>` full developer verification on a kind="wasm" plugin.
    let tmp = tempfile::tempdir().unwrap();
    let plug_dir = tmp.path().join("acme-wasm-ohm");
    write_wasm_plugin(&plug_dir, "acme.wasm-ohm", &wasm);
    let test_out = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["plugin", "test"])
        .arg(&plug_dir)
        .env("NEXTEDA_DATA_DIR", tmp.path().join("test-data"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&test_out.stdout);
    let stderr = String::from_utf8_lossy(&test_out.stderr);
    assert!(
        test_out.status.success(),
        "plugin test failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("0 项失败"), "expected 0 failures: {stdout}");

    // 3. End-to-end `nexteda-host mcp` hosting an installed kind="wasm" plugin (zero --plugins).
    let store_dir = tmp.path().join("data/plugins/store/acme.wasm-ohm");
    write_wasm_plugin(&store_dir, "acme.wasm-ohm", &wasm);
    let found = inspect_plugin(&store_dir).unwrap();
    let mut plugins = std::collections::BTreeMap::new();
    plugins.insert(
        "acme.wasm-ohm".to_owned(),
        Installed {
            dir: "acme.wasm-ohm".to_owned(),
            digest: found.digest,
            file_hashes: found.file_hashes,
            enabled: true,
            installed_at_ms: 0,
            market: None,
            withdrawals: Default::default(),
            source: Source::Folder {
                location: "local-wasm".into(),
            },
        },
    );
    let state = StateFile {
        version: 1,
        plugins,
    };
    fs::write(
        tmp.path().join("data/plugins/state.json"),
        serde_json::to_vec_pretty(&state).unwrap(),
    )
    .unwrap();

    let mut host = Host::start(tmp.path());
    let init = host.request(
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "elicitation": { "form": {} } },
            "clientInfo": { "name": "wasm-e2e", "version": "1.0" }
        }),
    );
    assert!(init["result"]["serverInfo"].is_object(), "{init}");
    host.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    let listed = host.request(
        "tools/call",
        json!({ "name": "plugins_list", "arguments": {} }),
    );
    let plugin_rows = listed["result"]["structuredContent"]["plugins"]
        .as_array()
        .unwrap();
    assert!(
        plugin_rows
            .iter()
            .any(|p| p["id"] == "acme.wasm-ohm" && p["kind"] == "wasm"),
        "expected acme.wasm-ohm (wasm) in plugins_list: {listed}"
    );

    let pinned = host.request(
        "tools/call",
        json!({ "name": "plugins_verify_tool_pins", "arguments": { "pluginId": "acme.wasm-ohm" } }),
    );
    assert_ne!(
        pinned["result"]["isError"], true,
        "pinning wasm plugin failed: {pinned}"
    );

    let tools = host.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(
        names.contains(&"acme_wasm_ohm__ohm_law"),
        "expected namespaced wasm tool in tools/list: {names:?}"
    );

    let call = host.request(
        "tools/call",
        json!({
            "name": "acme_wasm_ohm__ohm_law",
            "arguments": { "current_ma": 33, "resistance_ohm": 100 }
        }),
    );
    assert_ne!(
        call["result"]["isError"], true,
        "wasm tool call failed: {call}"
    );
    assert!(
        call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("3300"),
        "unexpected wasm tool output: {call}"
    );

    // 4. Launch-time tamper check: 1-byte mutation of server.wasm must fail `launch_spec`.
    let tampered_dir = tmp.path().join("tampered-wasm");
    write_wasm_plugin(&tampered_dir, "acme.tampered-wasm", &wasm);
    let loaded = nexteda_host::load_plugins(tmp.path())
        .unwrap()
        .into_iter()
        .find(|p| p.manifest.id == "acme.tampered-wasm")
        .unwrap();
    let mut mutated = wasm.clone();
    *mutated.last_mut().unwrap() ^= 0xff;
    fs::write(tampered_dir.join("server.wasm"), &mutated).unwrap();
    let ctx = nexteda_host::plugin_launch::LaunchContext::from_host_env(
        &tmp.path().join("project"),
        &tmp.path().join("runs"),
    )
    .unwrap();
    let err = nexteda_host::plugin_launch::launch_spec(&loaded, &ctx).unwrap_err();
    assert!(
        err.to_string().contains("contentSha256 mismatch"),
        "expected launch-time tamper mismatch, got: {err:#}"
    );
}

#[test]
fn wasm_sandbox_enforces_fuel_memory_zero_fs_zero_env_and_zero_network() {
    // 1. CPU fuel exhaustion stops an infinite loop cleanly (both API and CLI).
    let spin_wasm = wat::parse_str(
        r#"(module
          (func (export "_start")
            (loop $spin (br $spin)))
        )"#,
    )
    .unwrap();
    let err = run_wasi_with_io(
        &spin_wasm,
        WasmConfig {
            fuel: 5_000,
            max_memory_bytes: 1024 * 1024,
        },
        Cursor::new(Vec::<u8>::new()),
        SharedBuf::default(),
        SharedBuf::default(),
    )
    .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("fuel"),
        "expected fuel error, got: {err:#}"
    );

    let tmp = tempfile::tempdir().unwrap();
    let spin_path = tmp.path().join("spin.wasm");
    fs::write(&spin_path, &spin_wasm).unwrap();
    let cli = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["wasm-exec"])
        .arg(&spin_path)
        .args(["--fuel", "5000"])
        .output()
        .unwrap();
    assert!(!cli.status.success(), "infinite loop wasm-exec must fail");
    assert!(
        String::from_utf8_lossy(&cli.stderr)
            .to_lowercase()
            .contains("fuel"),
        "stderr should report fuel exhaustion: {}",
        String::from_utf8_lossy(&cli.stderr)
    );

    // 2. Per-request newline fuel refresh allows multiple lines whose sum exceeds 1 budget,
    //    while a single line that spins still hits OutOfFuel.
    let line_work_wasm = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "fd_read"
            (func $fd_read (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "_start")
            (local $i i32)
            (block $eof
              (loop $lines
                (i32.store (i32.const 0) (i32.const 64))
                (i32.store (i32.const 4) (i32.const 16))
                (drop (call $fd_read (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 8)))
                (br_if $eof (i32.eqz (i32.load (i32.const 8))))
                ;; Burn ~300 fuel per line
                (local.set $i (i32.const 0))
                (loop $work
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br_if $work (i32.lt_u (local.get $i) (i32.const 80)))
                )
                (br $lines)
              )
            )
          )
        )"#,
    )
    .unwrap();
    // 10 lines * ~300 fuel = ~3000 fuel, succeeds with fuel = 1200 per request.
    let ten_lines = "a\n".repeat(10);
    let code = run_wasi_with_io(
        &line_work_wasm,
        WasmConfig {
            fuel: 1_200,
            max_memory_bytes: 1024 * 1024,
        },
        Cursor::new(ten_lines.into_bytes()),
        SharedBuf::default(),
        SharedBuf::default(),
    )
    .unwrap();
    assert_eq!(code, 0);

    // 3. Linear memory cap refuses memory bombs (`memory.grow` returns -1).
    let mem_bomb_wasm = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "fd_write"
            (func $fd_write (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "_start")
            (local $res i32)
            ;; Try to grow by 64 pages (4 MiB) when limit is 1 MiB (16 pages).
            (local.set $res (memory.grow (i32.const 64)))
            ;; Write 'F' if refused (-1), 'G' if grew.
            (i32.store8 (i32.const 64)
              (select (i32.const 70) (i32.const 71) (i32.eq (local.get $res) (i32.const -1))))
            (i32.store (i32.const 0) (i32.const 64))
            (i32.store (i32.const 4) (i32.const 1))
            (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
          )
        )"#,
    )
    .unwrap();
    let out = SharedBuf::default();
    let code = run_wasi_with_io(
        &mem_bomb_wasm,
        WasmConfig {
            fuel: 100_000,
            max_memory_bytes: 1024 * 1024,
        },
        Cursor::new(Vec::<u8>::new()),
        out.clone(),
        SharedBuf::default(),
    )
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(
        out.text(),
        "F",
        "memory.grow must be refused by StoreLimits"
    );

    // 4. Zero-I/O filesystem + zero-env probe:
    //    path_open -> ENOTCAPABLE (76), fd_prestat_get(3) -> EBADF (8),
    //    fd_read(3) -> EBADF (8), fd_write(3) -> EBADF (8), environ_sizes_get -> (0, 0).
    let fs_env_probe = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "path_open"
            (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_prestat_get"
            (func $fd_prestat_get (param i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_read"
            (func $fd_read (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_write"
            (func $fd_write (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "environ_sizes_get"
            (func $environ_sizes_get (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 128) "/etc/passwd")
          (func (export "_start")
            (local $e_open i32)
            (local $e_pre i32)
            (local $e_rd i32)
            (local $e_wr i32)
            (local $e_env i32)
            (local.set $e_open
              (call $path_open
                (i32.const 3) (i32.const 0) (i32.const 128) (i32.const 11)
                (i32.const 0) (i64.const 0) (i64.const 0) (i32.const 0) (i32.const 200)))
            (local.set $e_pre (call $fd_prestat_get (i32.const 3) (i32.const 208)))
            (local.set $e_rd (call $fd_read (i32.const 3) (i32.const 0) (i32.const 0) (i32.const 216)))
            (local.set $e_wr (call $fd_write (i32.const 3) (i32.const 0) (i32.const 0) (i32.const 220)))
            (local.set $e_env (call $environ_sizes_get (i32.const 224) (i32.const 228)))
            ;; Pack 7 raw bytes to stdout: [e_open, e_pre, e_rd, e_wr, e_env, env_cnt, env_sz]
            (i32.store8 (i32.const 64) (local.get $e_open))
            (i32.store8 (i32.const 65) (local.get $e_pre))
            (i32.store8 (i32.const 66) (local.get $e_rd))
            (i32.store8 (i32.const 67) (local.get $e_wr))
            (i32.store8 (i32.const 68) (local.get $e_env))
            (i32.store8 (i32.const 69) (i32.load (i32.const 224)))
            (i32.store8 (i32.const 70) (i32.load (i32.const 228)))
            (i32.store (i32.const 0) (i32.const 64))
            (i32.store (i32.const 4) (i32.const 7))
            (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))
          )
        )"#,
    )
    .unwrap();
    let probe_path = tmp.path().join("probe.wasm");
    fs::write(&probe_path, &fs_env_probe).unwrap();
    let probe_out = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["wasm-exec"])
        .arg(&probe_path)
        .env("NEXTEDA_SECRET_CANARY", "super-secret-value")
        .output()
        .unwrap();
    assert!(probe_out.status.success());
    assert_eq!(
        probe_out.stdout,
        vec![76, 8, 8, 8, 0, 0, 0],
        "expected [ENOTCAPABLE=76, EBADF=8, EBADF=8, EBADF=8, ESUCCESS=0, env_count=0, env_buf=0]"
    );

    // 5. Zero-network isolation: importing WASI socket APIs fails instantiation.
    let net_wasm = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "sock_accept"
            (func $sock_accept (param i32 i32 i32) (result i32)))
          (func (export "_start")
            (drop (call $sock_accept (i32.const 3) (i32.const 0) (i32.const 0))))
        )"#,
    )
    .unwrap();
    let net_err = run_wasi_with_io(
        &net_wasm,
        WasmConfig::default(),
        Cursor::new(Vec::<u8>::new()),
        SharedBuf::default(),
        SharedBuf::default(),
    )
    .unwrap_err();
    assert!(
        net_err.to_string().contains("sock_accept")
            || net_err.to_string().to_lowercase().contains("import"),
        "expected missing socket import error, got: {net_err:#}"
    );
}
