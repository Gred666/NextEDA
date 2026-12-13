//! Self-spawning benchmark of a trusted, fixed guest. No user plugins accepted.
mod rules;
use rules::Row;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Instant;
use std::{env, fs, hint::black_box};
use wasmtime::component::{Component, Linker, TypedFunc};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};

const MAX: usize = 65_536;
const FUEL: u64 = 100_000_000;
const CASES: &[(Row, u8)] = &[
    // #59 editor readback: 10 mil and 2.5 mil vs 5 mil (not a factory limit).
    ((1, 254_000, 0, 127_000), 0),
    ((1, 63_500, 0, 127_000), 1),
    ((1, 99_999, 0, 100_000), 1),
    ((1, 100_000, 0, 100_000), 0),
    ((1, 100_001, 0, 100_000), 0),
    ((2, 99_999, 0, 100_000), 1),
    ((2, 100_000, 0, 100_000), 0),
    ((3, 299_999, 100_000, 100_000), 1),
    ((3, 300_000, 100_000, 100_000), 0),
    ((3, 300_001, 100_000, 100_000), 0),
    ((3, 1, 2, 1), 2),
    ((3, i64::MAX, 1, i64::MAX), 1),
    ((0, -1, -1, -1), 3),
    ((1, -1, 0, 1), 2),
    ((2, 1, 0, 0), 2),
    ((3, 300_000, -1, 100_000), 2),
    ((4, 1, 1, 1), 2),
];

type Check<'a> = TypedFunc<(&'a [Row],), (Vec<u8>,)>;
struct Guest(Store<StoreLimits>, Check<'static>);

impl Guest {
    fn load(bytes: &[u8]) -> Self {
        let engine = Engine::new(Config::new().consume_fuel(true)).unwrap();
        let component = Component::new(&engine, bytes).unwrap();
        let limits = StoreLimitsBuilder::new()
            .memory_size(16 << 20)
            .memories(1)
            .build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|s| s);
        store.set_fuel(FUEL).unwrap();
        let instance = Linker::new(&engine)
            .instantiate(&mut store, &component)
            .unwrap();
        let check = instance.get_typed_func(&mut store, "evaluate").unwrap();
        Self(store, check)
    }

    fn run(&mut self, rows: &[Row]) -> Vec<u8> {
        self.0.set_fuel(FUEL).unwrap();
        let check: Check<'_> = self.1;
        check.call(&mut self.0, (rows,)).unwrap().0
    }
}

// Same framed pipe, decoding and reply for both worker variants.
fn worker(wasm: bool) {
    let mut guest = wasm.then(|| Guest::load(&fs::read("sample.component.wasm").unwrap()));
    let mut rows = Vec::with_capacity(MAX);
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut len = [0; 4];
        input.read_exact(&mut len).unwrap();
        let count = u32::from_le_bytes(len) as usize;
        if count == 0 {
            break;
        }
        assert!(count <= MAX);
        let mut buf = vec![0; count * 28];
        input.read_exact(&mut buf).unwrap();
        rows.clear();
        rows.extend(buf.chunks_exact(28).map(|b| {
            (
                u32::from_le_bytes(b[..4].try_into().unwrap()),
                i64::from_le_bytes(b[4..12].try_into().unwrap()),
                i64::from_le_bytes(b[12..20].try_into().unwrap()),
                i64::from_le_bytes(b[20..].try_into().unwrap()),
            )
        }));
        let result = match &mut guest {
            Some(g) => g.run(&rows),
            None => rules::evaluate(&rows),
        };
        assert_eq!(result.len(), count);
        output.write_all(&result).unwrap();
        output.flush().unwrap();
    }
}

fn measure(mode: &str, rows: &[Row], want: &[u8]) -> (u128, u128) {
    let start = Instant::now();
    let mut child = matches!(mode, "native-worker" | "wasm-worker").then(|| {
        Command::new(env::current_exe().unwrap())
            .arg(mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let mut guest =
        (mode == "wasm").then(|| Guest::load(&fs::read("sample.component.wasm").unwrap()));
    let mut call = || {
        if let Some(c) = &mut child {
            let mut packet = (rows.len() as u32).to_le_bytes().to_vec();
            packet.reserve(rows.len() * 28);
            for &(kind, a, b, min) in rows {
                packet.extend(kind.to_le_bytes());
                for x in [a, b, min] {
                    packet.extend(x.to_le_bytes());
                }
            }
            c.stdin.as_mut().unwrap().write_all(&packet).unwrap();
            let mut out = vec![0; rows.len()];
            c.stdout.as_mut().unwrap().read_exact(&mut out).unwrap();
            out
        } else if let Some(g) = &mut guest {
            g.run(rows)
        } else {
            rules::evaluate(black_box(rows))
        }
    };
    let first = call();
    let cold = start.elapsed().as_nanos();
    assert_eq!(first, want);
    let mut times = Vec::new();
    for _ in 0..11 {
        let start = Instant::now();
        let actual = call();
        times.push(start.elapsed().as_nanos());
        assert_eq!(actual, want);
    }
    if let Some(mut c) = child {
        c.stdin.take().unwrap().write_all(&[0; 4]).unwrap();
        assert!(c.wait().unwrap().success());
    }
    times.sort_unstable();
    (cold, times[5])
}

fn check_failure() {
    let failure = Command::new(env::current_exe().unwrap())
        .arg("no-fuel")
        .output()
        .unwrap();
    assert_eq!(failure.status.code(), Some(23));
    assert!(failure.stdout.is_empty());
    // A fresh process has to recheck the entire input, including the failing trace.
    let (rows, want): (Vec<_>, Vec<_>) = CASES.iter().copied().unzip();
    measure("wasm-worker", &rows, &want);
    println!("fuel trap: no verdict; fresh worker matched all cases");
}

fn main() {
    if let Some(mode) = env::args().nth(1) {
        if mode == "no-fuel" {
            let mut guest = Guest::load(&fs::read("sample.component.wasm").unwrap());
            guest.0.set_fuel(0).unwrap();
            let check: Check<'_> = guest.1;
            let err = check
                .call(&mut guest.0, (&[CASES[0].0, CASES[1].0],))
                .unwrap_err();
            assert!(matches!(err.downcast_ref::<Trap>(), Some(Trap::OutOfFuel)));
            std::process::exit(23);
        }
        assert!(matches!(mode.as_str(), "native-worker" | "wasm-worker"));
        return worker(mode == "wasm-worker");
    }
    let module = fs::read("dfm_sample.wasm").unwrap();
    let component = wit_component::ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    fs::write("sample.component.wasm", &component).unwrap();
    println!("component bytes: {}", component.len());
    check_failure();
    for n in [64, 4096, MAX] {
        let (rows, want): (Vec<_>, Vec<_>) = CASES.iter().copied().cycle().take(n).unzip();
        let modes = ["native", "wasm", "native-worker", "wasm-worker"];
        let mut samples = [const { (Vec::new(), Vec::new()) }; 4];
        for trial in 0..7 {
            for j in 0..4 {
                let i = (j + trial) % 4;
                let (cold, warm) = measure(modes[i], &rows, &want);
                samples[i].0.push(cold);
                samples[i].1.push(warm);
            }
        }
        for (name, (mut cold, mut warm)) in modes.iter().zip(samples) {
            cold.sort_unstable();
            warm.sort_unstable();
            println!(
                "{n} {name} first/warm us: {:.3} {:.3}",
                cold[3] as f64 / 1e3,
                warm[3] as f64 / 1e3
            );
        }
    }
}
