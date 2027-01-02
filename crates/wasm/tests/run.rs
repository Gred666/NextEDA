//! `nexteda-wasm` with a real Rust program compiled for WASI (`fixtures/guest.rs`), and with small
//! modules for what a compiler does not produce.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

fn guest() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("guest.wasm");
        let status = Command::new("rustc")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["--edition", "2024", "--target", "wasm32-wasip1", "-O"])
            .arg("tests/fixtures/guest.rs")
            .arg("-o")
            .arg(&out)
            .status();
        assert!(
            status.is_ok_and(|s| s.success()),
            "cannot compile the guest: rustup target add wasm32-wasip1"
        );
        out
    })
}

fn run(module: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-wasm"))
        .arg(module)
        .args(args)
        .env("NEXTEDA_TEST_SECRET", "secret")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A module that has ended reads no more.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

/// A folder to read, one to write, and what the guest says to each command.
struct Rig {
    dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["读 的/sub", "out", "private"] {
            fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        fs::write(dir.path().join("读 的/a.txt"), "alpha").unwrap();
        fs::write(dir.path().join("private/key"), "secret").unwrap();
        Self { dir }
    }

    fn at(&self, name: &str) -> String {
        let path = self.dir.path().join(name);
        path.to_str().unwrap().replace('\\', "/")
    }

    fn say(&self, commands: &[&str]) -> Vec<String> {
        let (input, output) = (self.at("读 的"), self.at("out"));
        let stdin: String = commands
            .iter()
            .map(|c| c.replace("IN", &input).replace("OUT", &output) + "\n")
            .collect();
        let out = run(guest(), &["--read", &input, "--write", &output], &stdin);
        let said = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success(), "{said}{:?}", out.stderr);
        said.lines().map(str::to_owned).collect()
    }
}

#[test]
fn a_program_uses_its_folders_under_the_paths_they_have() {
    let rig = Rig::new();
    let said = rig.say(&[
        "read|IN/a.txt",
        "list|IN",
        "read|IN/sub/../a.txt",
        "write|OUT/x|one",
        "append|OUT/x|two",
        "read|OUT/x",
        "tail|OUT/x",
        "size|OUT/x",
        "mkdir|OUT/d/e",
        "mkdir|OUT",
        "mkdir|IN/sub",
        "rename|OUT/x|OUT/d/e/y",
        "copy|IN/a.txt|OUT/copy",
        "list|OUT/d/e",
        "remove|OUT/d/e/y",
        "remove-dir|OUT/d",
        "list|OUT",
        "sleep",
        "about",
    ]);
    assert_eq!(
        said,
        [
            "alpha",
            "a.txt sub/",
            "alpha",
            "done",
            "done",
            "onetwo",
            "wo",
            "6",
            "done",
            "done",
            "done",
            "done",
            "5",
            "y",
            "done",
            "done",
            "copy",
            "true",
            r#"["guest.wasm"] 0"#,
        ]
    );
}

#[test]
fn nothing_else_is_in_reach() {
    let rig = Rig::new();
    let private = rig.at("private/key");
    let said = rig.say(&[
        &format!("read|{private}"),
        "read|IN/../private/key",
        "read|IN/../a.txt",
        "read|IN/../../../../../../etc/passwd",
        "read|/etc/passwd",
        "read|../private/key",
        "write|IN/a.txt|changed",
        "write|IN/new|x",
        "remove|IN/a.txt",
        "rename|IN/a.txt|OUT/a.txt",
        "rename|OUT|OUT/a.txt",
        "mkdir|IN/new",
        "remove-dir|OUT/.",
        "write|OUT/../private/key|x",
        "write|OUT/a:b|x",
        r"write|OUT/a\b|x",
        "grow|OUT/none|1",
        "connect|127.0.0.1:80",
        "start|ls",
    ]);
    for (at, said) in said.iter().enumerate() {
        assert!(said.starts_with("error: "), "{at}: {said}");
    }
    assert_eq!(said.len(), 19);
    assert_eq!(fs::read_to_string(&private).unwrap(), "secret");
    assert_eq!(
        rig.say(&["read|IN/a.txt", "list|IN"]),
        ["alpha", "a.txt sub/"]
    );
    assert_eq!(fs::read_dir(rig.at("out")).unwrap().count(), 0);
}

#[test]
fn a_link_is_neither_followed_nor_listed() {
    let rig = Rig::new();
    for (to, name) in [("private", "out/dir"), ("private/key", "out/file")] {
        let (to, link) = (rig.at(to), rig.at(name));
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        // A junction needs no privilege, and only leads to folders.
        #[cfg(windows)]
        if Path::new(&to).is_dir() {
            let (to, link) = (to.replace('/', "\\"), link.replace('/', "\\"));
            let made = Command::new("cmd")
                .args(["/c", "mklink", "/J", &link, &to])
                .status();
            assert!(made.unwrap().success());
        }
    }
    let said = rig.say(&[
        "read|OUT/dir/key",
        "list|OUT/dir",
        "write|OUT/dir/new|x",
        "write|OUT/file|x",
        "remove-dir|OUT/dir",
        "list|OUT",
    ]);
    #[cfg(unix)]
    assert!(said[3].starts_with("error: "), "{said:?}");
    for at in [0, 1, 2, 4] {
        assert!(said[at].starts_with("error: "), "{at}: {said:?}");
    }
    // Where no link to a file was made, the write went into a new one.
    assert_eq!(said[5], if cfg!(windows) { "file" } else { "" });
    assert_eq!(fs::read_dir(rig.at("private")).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(rig.at("private/key")).unwrap(), "secret");
}

#[test]
fn a_plugin_reads_its_own_folder_and_cannot_change_it() {
    let dir = tempfile::tempdir().unwrap();
    fs::copy(guest(), dir.path().join("tool.wasm")).unwrap();
    fs::write(dir.path().join("table.csv"), "1,2").unwrap();
    let out = run(
        &dir.path().join("tool.wasm"),
        &[],
        "read|table.csv\nwrite|table.csv|x\nabout\n",
    );
    let said = String::from_utf8(out.stdout).unwrap();
    let said: Vec<&str> = said.lines().collect();
    assert_eq!(said[0], "1,2");
    assert!(said[1].starts_with("error: "), "{said:?}");
    assert_eq!(said[2], r#"["tool.wasm"] 0"#);
}

#[test]
fn what_it_may_use_up_is_limited() {
    let rig = Rig::new();
    let said = rig.say(&[
        "memory|100000000",
        "memory|600000000",
        "open-many|IN/a.txt",
        "write|OUT/big|x",
        "grow|OUT/big|2000000000",
        "size|OUT/big",
    ]);
    assert_eq!(said[0], "got it");
    assert!(said[1].starts_with("error: "), "{said:?}");
    assert_eq!(said[2], "true");
    assert!(said[4].starts_with("error: "), "{said:?}");
    assert_eq!(said[5], "1");

    let ended = run(guest(), &["--fuel", "100000000"], "spin\n");
    assert_eq!(ended.status.code(), Some(1));
    let why = String::from_utf8(ended.stderr).unwrap();
    assert!(why.contains("computed too long"), "{why}");
    // The budget is for one message, not for the life of the program.
    let many = "about\n".repeat(300);
    let ended = run(guest(), &["--fuel", "1000000"], &many);
    assert!(ended.status.success(), "{:?}", ended.stderr);
    assert_eq!(ended.stdout.split(|b| *b == b'\n').count(), 301);
}

/// Runs `body` as `_start` of a module with one page of memory.
fn module(body: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.wasm");
    let wat = format!(
        r#"(module
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (import "wasi_snapshot_preview1" "sock_accept" (func $accept (param i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (table $t 1 funcref)
  (func (export "_start") {body}))"#
    );
    fs::write(&path, wat::parse_str(wat).unwrap()).unwrap();
    run(&path, &["--fuel", "50000000"], "")
}

#[test]
fn a_hostile_module_gets_errors_and_no_more() {
    // A table is memory too.
    let grown = module(
        "(call $exit (i32.eq (table.grow $t (ref.null func) (i32.const 20000000)) (i32.const -1)))",
    );
    assert_eq!(grown.status.code(), Some(1), "{:?}", grown.stderr);
    // Buffers outside the memory, and a length that wraps around.
    for (at, len) in [("0", "65537"), ("65535", "2"), ("-1", "2"), ("8", "-1")] {
        let bad = module(&format!(
            "(i32.store (i32.const 0) (i32.const {at})) (i32.store (i32.const 4) (i32.const {len}))
             (call $exit (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))"
        ));
        assert_eq!(
            (bad.status.code(), bad.stdout.len()),
            (Some(21), 0),
            "{at} {len}"
        );
    }
    let bad = module("(call $exit (call $random (i32.const 65000) (i32.const 1000)))");
    assert_eq!(bad.status.code(), Some(21));
    let bad = module("(call $exit (call $accept (i32.const 3) (i32.const 0) (i32.const 0)))");
    assert_eq!(bad.status.code(), Some(76));
    // Work done for it is not free: a byte costs as much as a step, and so do many small calls.
    let written = module(
        "(i32.store (i32.const 4) (i32.const 1000))
         (loop $l (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8))) (br $l))",
    );
    let why = String::from_utf8(written.stderr).unwrap();
    assert!(why.contains("computed too long"), "{why}");
    let bytes = written.stdout.len();
    assert!((1_000_000..50_000_000).contains(&bytes), "{bytes}");
    let random = "(loop $l (drop (call $random (i32.const 0) (i32.const 60000))) (br $l))";
    let why = String::from_utf8(module(random).stderr).unwrap();
    assert!(why.contains("computed too long"), "{why}");

    // Failing fd_write / fd_read calls must still pay call + per-iovec fuel before parsing iovs,
    // whether `moved` is invalid or the 1024th iovec is out of bounds.
    let dir = tempfile::tempdir().unwrap();
    for (name, call_name, fd, moved, poison_last_iov, iters, fuel) in [
        (
            "bad_write_moved.wasm",
            "fd_write",
            1,
            -1,
            false,
            500,
            "200000",
        ),
        (
            "bad_read_moved.wasm",
            "fd_read",
            0,
            -1,
            false,
            500,
            "200000",
        ),
        (
            "bad_write_last_iov.wasm",
            "fd_write",
            1,
            8192,
            true,
            20,
            "100000",
        ),
    ] {
        let path = dir.path().join(name);
        let setup = if poison_last_iov {
            "(i32.store (i32.const 8184) (i32.const 65535)) (i32.store (i32.const 8188) (i32.const 2))"
        } else {
            ""
        };
        let wat = format!(
            r#"(module
  (import "wasi_snapshot_preview1" "{call_name}" (func $io (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (func (export "_start") (local $i i32)
    {setup}
    (loop $l
      (drop (call $io (i32.const {fd}) (i32.const 0) (i32.const 1024) (i32.const {moved})))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $l (i32.lt_u (local.get $i) (i32.const {iters}))))))"#
        );
        fs::write(&path, wat::parse_str(wat).unwrap()).unwrap();
        let out = run(&path, &["--fuel", fuel], "");
        let why = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(1), "{name}: {why}");
        assert!(why.contains("computed too long"), "{name}: {why}");
    }

    // Total iov byte length exceeding u32::MAX (WASI size) must return EINVAL (28) without
    // writing or truncating nwritten.
    let overflow_path = dir.path().join("iov_overflow.wasm");
    let overflow_wat = r#"(module
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (memory (export "memory") 80)
  (func (export "_start") (local $i i32)
    (loop $fill
      (i32.store (i32.mul (local.get $i) (i32.const 8)) (i32.const 0))
      (i32.store (i32.add (i32.mul (local.get $i) (i32.const 8)) (i32.const 4)) (i32.const 5242880))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $fill (i32.lt_u (local.get $i) (i32.const 1024))))
    (call $exit (call $write (i32.const 1) (i32.const 0) (i32.const 1024) (i32.const 8192)))))"#;
    fs::write(&overflow_path, wat::parse_str(overflow_wat).unwrap()).unwrap();
    let overflow = run(&overflow_path, &["--fuel", "50000000"], "");
    assert_eq!(
        (overflow.status.code(), overflow.stdout.len()),
        (Some(28), 0),
        "{}",
        String::from_utf8_lossy(&overflow.stderr)
    );
}

#[test]
fn runtime_boundaries_exit_codes_start_and_limits_hold() {
    let dir = tempfile::tempdir().unwrap();
    let run_wat = |name: &str, wat: &str, args: &[&str]| {
        let path = dir.path().join(name);
        fs::write(&path, wat::parse_str(wat).unwrap()).unwrap();
        run(&path, args, "")
    };

    // proc_exit edge values: 0 and 255 pass through; >255 maps to 1 (never wraps 256 to 0).
    for (code, expected) in [(0u32, 0), (255, 255), (256, 1), (u32::MAX, 1)] {
        let out = run_wat(
            &format!("exit_{code}.wasm"),
            &format!(
                r#"(module
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (func (export "_start") (call $exit (i32.const {}))))"#,
                code as i32
            ),
            &[],
        );
        assert_eq!(out.status.code(), Some(expected), "proc_exit({code})");
        assert!(out.stderr.is_empty(), "proc_exit({code}): {:?}", out.stderr);
    }

    // proc_raise exits with 134 without stderr noise.
    let raised = run_wat(
        "raise.wasm",
        r#"(module
  (import "wasi_snapshot_preview1" "proc_raise" (func $raise (param i32) (result i32)))
  (func (export "_start") (drop (call $raise (i32.const 6)))))"#,
        &[],
    );
    assert_eq!(raised.status.code(), Some(134));
    assert!(raised.stderr.is_empty(), "{:?}", raised.stderr);

    // (start $f) runs during instantiation: proc_exit, OutOfFuel, and WASI calls all work.
    for (code, expected) in [(0u32, 0), (42, 42), (256, 1)] {
        let out = run_wat(
            &format!("start_exit_{code}.wasm"),
            &format!(
                r#"(module
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (func $init (call $exit (i32.const {code})))
  (start $init))"#
            ),
            &[],
        );
        assert_eq!(out.status.code(), Some(expected), "start proc_exit({code})");
        assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    }
    let start_spin = run_wat(
        "start_spin.wasm",
        r#"(module
  (func $init (loop $l (br $l)))
  (start $init))"#,
        &["--fuel", "10000"],
    );
    assert_eq!(start_spin.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&start_spin.stderr).contains("computed too long"),
        "{}",
        String::from_utf8_lossy(&start_spin.stderr)
    );
    let start_write = run_wat(
        "start_write.wasm",
        r#"(module
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "\10\00\00\00\02\00\00\00")
  (data (i32.const 16) "hi")
  (func $init (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8))))
  (start $init)
  (func (export "_start")))"#,
        &[],
    );
    assert!(start_write.status.success(), "{:?}", start_write.stderr);
    assert_eq!(start_write.stdout, b"hi");

    // Fuel CLI edge cases: 0 traps OutOfFuel, u64::MAX runs, invalid values fail with usage.
    let noop = r#"(module (func (export "_start")))"#;
    let zero_fuel = run_wat("zero_fuel.wasm", noop, &["--fuel", "0"]);
    assert_eq!(zero_fuel.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&zero_fuel.stderr).contains("computed too long"),
        "{}",
        String::from_utf8_lossy(&zero_fuel.stderr)
    );
    let max_fuel = run_wat("max_fuel.wasm", noop, &["--fuel", &u64::MAX.to_string()]);
    assert!(max_fuel.status.success(), "{:?}", max_fuel.stderr);
    for bad in ["abc", "-1", ""] {
        let out = run_wat("bad_fuel.wasm", noop, &["--fuel", bad]);
        assert_eq!(out.status.code(), Some(1), "fuel={bad:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("usage:"),
            "fuel={bad:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // StoreLimits: 512 MiB exact memory allowed; 512 MiB + 1 page, 9 tables, and 1_000_001 table
    // elements rejected at instantiation.
    let mem_exact = run_wat(
        "mem_exact.wasm",
        r#"(module (memory (export "memory") 8192) (func (export "_start")))"#,
        &[],
    );
    assert!(mem_exact.status.success(), "{:?}", mem_exact.stderr);
    let mem_over = run_wat(
        "mem_over.wasm",
        r#"(module (memory (export "memory") 8193) (func (export "_start")))"#,
        &[],
    );
    assert_eq!(mem_over.status.code(), Some(1));
    let nine_tables = run_wat(
        "nine_tables.wasm",
        r#"(module
  (table 1 funcref) (table 1 funcref) (table 1 funcref)
  (table 1 funcref) (table 1 funcref) (table 1 funcref)
  (table 1 funcref) (table 1 funcref) (table 1 funcref)
  (func (export "_start")))"#,
        &[],
    );
    assert_eq!(nine_tables.status.code(), Some(1));
    let big_table = run_wat(
        "big_table.wasm",
        r#"(module (table 1000001 funcref) (func (export "_start")))"#,
        &[],
    );
    assert_eq!(big_table.status.code(), Some(1));

    // Infinite recursion traps cleanly as a Wasm stack overflow without aborting the host process.
    let overflow = run_wat(
        "stack_overflow.wasm",
        r#"(module (func $f (export "_start") (call $f)))"#,
        &["--fuel", "100000000"],
    );
    let why = String::from_utf8_lossy(&overflow.stderr);
    assert_eq!(overflow.status.code(), Some(1), "{why}");
    assert!(
        why.contains("the plugin crashed") && why.contains("call stack exhausted"),
        "{why}"
    );
}

#[test]
fn what_is_no_module_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.wasm");
    fs::write(&path, "no module").unwrap();
    assert_eq!(run(&path, &[], "").status.code(), Some(1));
    assert_eq!(run(guest(), &["--read"], "").status.code(), Some(1));
    let missing = dir.path().join("none");
    let missing = missing.to_str().unwrap();
    assert_eq!(
        run(guest(), &["--read", missing], "").status.code(),
        Some(1)
    );
}

/// A module that imports a call that is not there does not start, whether or not it makes it.
#[test]
fn every_call_of_preview_1_is_there() {
    // Parameters as i (i32) and l (i64); all but `proc_exit` answer an i32.
    const CALLS: &str = "args_get ii, args_sizes_get ii, environ_get ii, environ_sizes_get ii, \
        clock_res_get ii, clock_time_get ili, fd_advise illi, fd_allocate ill, fd_close i, \
        fd_datasync i, fd_fdstat_get ii, fd_fdstat_set_flags ii, fd_fdstat_set_rights ill, \
        fd_filestat_get ii, fd_filestat_set_size il, fd_filestat_set_times illi, fd_pread iiili, \
        fd_prestat_get ii, fd_prestat_dir_name iii, fd_pwrite iiili, fd_read iiii, \
        fd_readdir iiili, fd_renumber ii, fd_seek ilii, fd_sync i, fd_tell ii, fd_write iiii, \
        path_create_directory iii, path_filestat_get iiiii, path_filestat_set_times iiiilli, \
        path_link iiiiiii, path_open iiiiillii, path_readlink iiiiii, path_remove_directory iii, \
        path_rename iiiiii, path_symlink iiiii, path_unlink_file iii, poll_oneoff iiii, \
        proc_exit i, proc_raise i, sched_yield , random_get ii, sock_accept iii, \
        sock_recv iiiiii, sock_send iiiii, sock_shutdown ii";
    let mut imports = String::new();
    for call in CALLS.split(',') {
        let (name, params) = call.trim_start().split_once(' ').unwrap();
        let params = params.replace('i', " i32").replace('l', " i64");
        let result = if name == "proc_exit" {
            ""
        } else {
            "(result i32)"
        };
        imports += &format!(
            r#"(import "wasi_snapshot_preview1" "{name}" (func (param{params}) {result}))"#
        );
    }
    assert_eq!(imports.matches("import").count(), 46);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.wasm");
    let wat =
        format!(r#"(module {imports} (memory (export "memory") 1) (func (export "_start")))"#);
    fs::write(&path, wat::parse_str(wat).unwrap()).unwrap();
    let out = run(&path, &[], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn simd128_executes_and_disallowed_proposals_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let run_wat = |name: &str, wat: &str| {
        let path = dir.path().join(name);
        fs::write(&path, wat::parse_str(wat).unwrap()).unwrap();
        run(&path, &[], "")
    };

    // Standard 128-bit SIMD works (used by compute-heavy plugins such as rten).
    let simd = run_wat(
        "simd.wasm",
        r#"(module
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (memory (export "memory") 1)
  (func (export "_start")
    (call $exit
      (i32x4.extract_lane 2
        (i32x4.add
          (v128.const i32x4 10 20 30 40)
          (v128.const i32x4 1 2 3 4))))))"#,
    );
    assert_eq!(
        simd.status.code(),
        Some(33),
        "{}",
        String::from_utf8_lossy(&simd.stderr)
    );

    // Relaxed SIMD, multi-memory, memory64, GC, typed function references, threads, exceptions,
    // custom page sizes and wide arithmetic are disabled at validation/compile time.
    for (name, wat) in [
        (
            "relaxed.wasm",
            r#"(module
  (memory (export "memory") 1)
  (func (export "_start")
    (drop (i32x4.relaxed_trunc_f32x4_s (v128.const f32x4 1.0 2.0 3.0 4.0)))))"#,
        ),
        (
            "multi_mem.wasm",
            r#"(module
  (memory (export "memory") 1)
  (memory 1)
  (func (export "_start")))"#,
        ),
        (
            "mem64.wasm",
            r#"(module
  (memory (export "memory") i64 1)
  (func (export "_start")))"#,
        ),
        (
            "func_ref.wasm",
            r#"(module
  (type $t (func))
  (func $f)
  (elem declare func $f)
  (func (export "_start")
    (call_ref $t (ref.func $f))))"#,
        ),
        (
            "gc_rec.wasm",
            r#"(module
  (rec (type $t (func)))
  (func (export "_start")))"#,
        ),
        (
            "gc_struct.wasm",
            r#"(module
  (type $s (struct (field i32)))
  (func (export "_start")))"#,
        ),
        (
            "threads.wasm",
            r#"(module
  (memory (export "memory") 1 2 shared)
  (func (export "_start")))"#,
        ),
        (
            "exceptions.wasm",
            r#"(module
  (tag $e)
  (func (export "_start") (throw $e)))"#,
        ),
        (
            "custom_page_sizes.wasm",
            r#"(module
  (memory (export "memory") 1 (pagesize 1))
  (func (export "_start")))"#,
        ),
        (
            "wide_arithmetic.wasm",
            r#"(module
  (func (export "_start")
    (drop (drop (i64.add128 (i64.const 0) (i64.const 0) (i64.const 0) (i64.const 0))))))"#,
        ),
    ] {
        let out = run_wat(name, wat);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{name}: {stderr}");
        assert!(stderr.contains("load the module"), "{name}: {stderr}");
    }
}
