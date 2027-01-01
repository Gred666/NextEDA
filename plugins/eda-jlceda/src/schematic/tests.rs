use super::*;

/// The full testcase 1 drawing and the netlist it must give, written by pin number.
const CASE1: &str = include_str!("../../../../testcases/01-mcu-sht40-board/schematic.json");
/// What `resolve.js` answered for its parts on 4.1.128.
const LIBRARY: &str = include_str!("../../tests/fixtures/case1-library.json");

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn edit(request: Value) -> SchematicEdit {
    serde_json::from_value(request).unwrap()
}

fn empty_page() -> Value {
    let tables = ["parts", "wires", "nets", "placements", "vias", "pcbNets"];
    let snapshot: serde_json::Map<_, _> = tables
        .iter()
        .map(|t| ((*t).to_owned(), json!({})))
        .collect();
    json!({"snapshot": snapshot, "details": {}, "symbols": {}})
}

fn plan_on(state: &Value, request: Value) -> Plan {
    Plan::new(&edit(request), state, &parse(LIBRARY)).unwrap()
}

/// The page as the editor would save `plan`: connected by geometry the way 4.1.128 does it.
/// A wire object joins the pins at the ends of its pieces; objects join only by name, their own
/// or that of a symbol at an end.
fn saved(before: &Value, request: &Value, plan: &Plan) -> Value {
    let mut state = before.clone();
    let library = parse(LIBRARY);
    let mut pins: Vec<(String, Point)> = Vec::new();
    for part in edit(request.clone()).parts {
        let device = &library["library"][&part.lcsc];
        let mut own = device["pins"].clone();
        for pin in own.as_array_mut().unwrap() {
            let at = (pin["x"].as_f64().unwrap(), pin["y"].as_f64().unwrap());
            let (dx, dy) = pose(at, part.rotation, part.mirror);
            pin["x"] = json!(part.x + dx);
            pin["y"] = json!(part.y + dy);
            let id = format!("{}.{}", part.designator, pin["pinNumber"].as_str().unwrap());
            pins.push((id, (part.x + dx, part.y + dy)));
        }
        state["snapshot"]["parts"][&part.designator] =
            json!({"supplier_part": part.lcsc, "x": part.x, "y": part.y, "pins": own});
        state["details"][&part.designator] = json!({
            "rotation": part.rotation, "mirror": part.mirror, "properties": {}, "noConnect": [],
        });
    }
    let script = plan.script();
    let mut nets = net_table(&state["snapshot"]["nets"]).unwrap();
    for (i, wire) in script["wires"].as_array().unwrap().iter().enumerate() {
        let line: Vec<[f64; 4]> = serde_json::from_value(wire["line"].clone()).unwrap();
        let ends = |at: Point| {
            line.iter()
                .any(|l| same((l[0], l[1]), at) || same((l[2], l[3]), at))
        };
        let symbol = script["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| ends((s["x"].as_f64().unwrap(), s["y"].as_f64().unwrap())));
        let name = wire["net"]
            .as_str()
            .or_else(|| symbol.and_then(|s| s["net"].as_str()))
            .map_or(format!("$1N{i}"), str::to_owned);
        let joined = pins.iter().filter(|(_, at)| ends(*at));
        nets.entry(name)
            .or_default()
            .extend(joined.map(|(id, _)| id.clone()));
    }
    state["snapshot"]["nets"] = json!(nets);
    for mark in script["noConnect"].as_array().unwrap() {
        let list = &mut state["details"][mark[0].as_str().unwrap()]["noConnect"];
        list.as_array_mut().unwrap().push(mark[1].clone());
    }
    for (name, wanted) in object(&script["properties"]).unwrap() {
        for (key, value) in object(wanted).unwrap() {
            state["details"][name]["properties"][key] = value.clone();
        }
    }
    state
}

#[test]
fn testcase_1_is_drawn_as_its_netlist_says() {
    let case = parse(CASE1);
    let before = empty_page();
    let plan = plan_on(&before, case["request"].clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(plan.warnings, []);
    let after = saved(&before, &case["request"], &plan);
    assert_eq!(
        net_table(&after["snapshot"]["nets"]).unwrap(),
        net_table(&case["netlist"]).unwrap()
    );
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        open_ends(&after).unwrap(),
        json!({"unconnectedPins": [], "singlePinNets": {}})
    );
}

#[test]
fn poses_match_the_editor() {
    // Measured on 4.1.128 with a part placed in each pose.
    for (rotation, plain, mirrored) in [
        (0, (1.0, 2.0), (-1.0, 2.0)),
        (90, (-2.0, 1.0), (2.0, 1.0)),
        (180, (-1.0, -2.0), (1.0, -2.0)),
        (270, (2.0, -1.0), (-2.0, -1.0)),
    ] {
        assert_eq!(pose((1.0, 2.0), rotation, false), plain, "{rotation}");
        assert_eq!(pose((1.0, 2.0), rotation, true), mirrored, "{rotation}");
    }
}

/// Two resistors side by side, 100 apart: pins at (80|120, 100) and (180|220, 100).
fn pair() -> Value {
    json!([
        {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
        {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100}
    ])
}

#[test]
fn everything_wrong_is_reported_at_once_and_nothing_is_drawable() {
    let part = |name: &str, lcsc: &str, x: i32| json!({"designator": name, "lcsc": lcsc, "x": x, "y": 500});
    let mut parts = pair().as_array().unwrap().clone();
    parts.extend([
        part("R1", "C25804", 400),
        part("r3", "C25804", 400),
        part("R4", "C25804", 403),
        part("R5", "C1", 400),
        part("R6", "C25804", 600),
        part("R7", "C25804", 605),
        // Bodies apart, but its left pin sits on the right pin of R6.
        part("R8", "C25804", 640),
    ]);
    let mut found = parse(LIBRARY);
    found["library"]["C1"] = json!({"error": "is not in the part library"});
    let request = json!({
        "parts": parts,
        "nets": [
            {"net": "A", "pins": ["R1.1", "R9.1", "R1", "R2.3"]},
            {"net": "B", "pins": ["R1.1"]},
            {"net": "sda", "pins": ["R2.1"]},
            {"net": "$1N1", "pins": ["R2.1"]},
            {"net": "A B", "pins": ["R2.1"]}
        ],
        "wires": [
            {"net": "C", "points": ["R2.1"]},
            {"net": "C", "points": [[0, 0], [3, 0]]},
            {"net": "C", "points": [[0, 0], [0, 0]]}
        ],
        "noConnect": ["R1.1"],
        "properties": {"R9": {"Note": "x"}, "R1": {"Footprint": "x", "Supplier Part": "C2"}}
    });
    let plan = Plan::new(&edit(request), &empty_page(), &found).unwrap();
    for expected in [
        "R1 already exists",
        "designator \"r3\"",
        "R4: x and y must be multiples of 5",
        "R5: C1 is not in the part library",
        "R7 overlaps R6",
        "R8.1 sits on R6.2",
        "no part R9 on this page",
        "pin \"R1\": expected DESIGNATOR.PIN",
        "R2 has no such pin; it has",
        "R1.1 is on net A, not B",
        "net \"sda\"",
        "net \"$1N1\"",
        "net \"A B\"",
        "at least two points",
        "[3, 0] must be multiples of 5",
        "repeats a point",
        "R1.1 is on net A, not no-connect",
        "properties: no part R9",
        "property \"Footprint\"",
        "property \"Supplier Part\"",
    ] {
        assert!(
            plan.problems.iter().any(|p| p.contains(expected)),
            "{expected}: {:#?}",
            plan.problems
        );
    }
    let error = plan.ensure_drawable().unwrap_err().to_string();
    assert!(error.starts_with("nothing was written; "), "{error}");
}

#[test]
fn wires_that_would_short_or_cross_something_are_refused() {
    let problems = |points: Value| {
        let request = json!({
            "parts": pair(),
            "nets": [{"net": "A", "pins": ["R1.2"]}],
            "wires": [{"net": "B", "points": points}],
        });
        plan_on(&empty_page(), request).problems
    };
    // R1.2 is at (120, 100); its label wire runs right to (140, 100).
    let shorts = "of B would short to A";
    for (points, expected) in [
        (json!([[130, 50], [130, 100]]), shorts),
        (json!([[140, 100], [140, 150]]), shorts),
        (json!([[130, 100], [160, 100]]), shorts),
        (json!([[120, 50], [120, 150]]), "runs over R1.2"),
        (json!([[180, 50], [180, 150]]), "runs over R2.1"),
        (json!([[200, 50], [200, 150]]), "runs through R2"),
    ] {
        let found = problems(points.clone());
        assert!(
            found.iter().any(|p| p.contains(expected)),
            "{points}: {found:?}"
        );
    }
    // Crossing in mid-air does not connect.
    assert_eq!(
        problems(json!([[130, 50], [130, 150]])),
        Vec::<String>::new()
    );
}

#[test]
fn existing_wires_are_respected() {
    let first = json!({
        "parts": pair(),
        "wires": [{"net": "A", "points": ["R1.2", "R2.1"]}],
    });
    let blank = empty_page();
    let mut page = saved(&blank, &first, &plan_on(&blank, first.clone()));
    // Unnamed in the editor, as when only a symbol names the net; the pins on it tell.
    page["snapshot"]["wires"] = json!({"w1": {"line": [120, 100, 180, 100], "net": ""}});
    let crossing = |net: &str| {
        let wires = json!([{"net": net, "points": [[150, 60], [150, 100]]}]);
        plan_on(&page, json!({"wires": wires})).problems
    };
    assert_eq!(crossing("A"), Vec::<String>::new());
    assert!(crossing("B")[0].contains("of B would short to A"));
    // A part on the page is neither overlapped nor renamed, and its nets are kept.
    let again = plan_on(
        &page,
        json!({"parts": pair(), "nets": [{"net": "B", "pins": ["R1.2"]}]}),
    );
    assert!(again.problems.contains(&"R1 already exists".to_owned()));
    assert!(
        again
            .problems
            .contains(&"R1.2 is on net A, not B".to_owned())
    );
}

#[test]
fn connected_wires_of_a_net_become_one_object_cut_at_every_joint() {
    let request = json!({
        "parts": pair(),
        "nets": [{"net": "GND", "pins": ["R1.2"], "as": "ground"}],
        "wires": [
            {"net": "GND", "points": ["R1.2", [120, 60], [180, 60], "R2.1"]},
            {"net": "GND", "points": [[150, 60], [150, 20]]},
            {"net": "GND", "points": [[0, 0], [50, 0]]}
        ],
    });
    let plan = plan_on(&empty_page(), request);
    assert_eq!(plan.problems, Vec::<String>::new());
    let wires = plan.script()["wires"].as_array().unwrap();
    assert_eq!(wires.len(), 2, "{wires:?}");
    let (joined, apart): (Vec<&Value>, Vec<&Value>) =
        wires.iter().partition(|w| w["net"].is_null());
    // The symbol names the first; the other touches nothing and needs the name.
    assert_eq!(
        *apart[0],
        json!({"line": [[0.0, 0.0, 50.0, 0.0]], "net": "GND"})
    );
    let pieces = joined[0]["line"].as_array().unwrap();
    for piece in [
        json!([120.0, 60.0, 150.0, 60.0]),
        json!([150.0, 60.0, 180.0, 60.0]),
        json!([150.0, 60.0, 150.0, 20.0]),
    ] {
        assert!(pieces.contains(&piece), "{piece} not in {pieces:?}");
    }
}

#[test]
fn a_pin_number_wins_over_a_name_and_a_name_takes_every_such_pin() {
    let mut found = parse(LIBRARY);
    // Pin 2 is named "1" as well.
    found["library"]["C25804"]["pins"][0]["pinName"] = json!("1");
    found["library"]["C25804"]["pins"][1]["pinName"] = json!("X");
    let request = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "J1", "lcsc": "C165948", "x": 400, "y": 400}
        ],
        "nets": [{"net": "A", "pins": ["R1.1", "J1.VBUS"]}],
    });
    let plan = Plan::new(&edit(request), &empty_page(), &found).unwrap();
    assert_eq!(plan.problems, Vec::<String>::new());
    let expected = ["J1.A4B9", "J1.B4A9", "R1.1"].map(str::to_owned);
    assert_eq!(plan.nets["A"], BTreeSet::from(expected));
}

#[test]
fn a_symbol_goes_beyond_the_label_of_the_next_pin() {
    let request = json!({
        "parts": [{"designator": "J1", "lcsc": "C165948", "x": 400, "y": 400}],
        "nets": [
            {"net": "VBUS", "pins": ["J1.A4B9"]},
            {"net": "GND", "pins": ["J1.A1B12", "J1.1"], "as": "ground"}
        ],
    });
    let plan = plan_on(&empty_page(), request);
    let x: Vec<&Value> = plan.script()["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["x"])
        .collect();
    // Pins at x 365 and 435; the VBUS label takes 40, a symbol alone 20.
    assert_eq!(x, [&json!(365.0 - 50.0), &json!(435.0 + 20.0)]);
}

#[test]
fn covered_symbols_are_warned_about_but_drawable() {
    let request = json!({
        "parts": [
            {"designator": "J1", "lcsc": "C165948", "x": 400, "y": 400},
            // Right where the symbol of the lowest shield pin goes.
            {"designator": "R1", "lcsc": "C25804", "x": 470, "y": 345}
        ],
        "nets": [{"net": "GND", "pins": ["J1.EH"], "as": "ground"}],
    });
    let plan = plan_on(&empty_page(), request);
    let text = plan.warning_texts().join("\n");
    assert!(text.contains("the symbol at J1.1 covers R1"), "{text}");
    assert!(text.contains("covers that of J1."), "{text}");
    // R1 is also in the way of the wire, which is a problem.
    assert!(plan.problems.iter().all(|p| p.contains("R1")));
}

#[test]
fn any_difference_from_the_saved_page_is_named() {
    let first = json!({"parts": pair(), "nets": [{"net": "OLD", "pins": ["R1.1", "R2.1"]}]});
    let blank = empty_page();
    let before = saved(&blank, &first, &plan_on(&blank, first.clone()));
    let request = json!({
        "parts": [{"designator": "R3", "lcsc": "C25804", "x": 300, "y": 300, "rotation": 90}],
        "nets": [{"net": "OLD", "pins": ["R3.1"]}],
        "noConnect": ["R1.2"],
        "properties": {"R3": {"Tolerance": "1%"}},
    });
    let plan = plan_on(&before, request.clone());
    let good = saved(&before, &request, &plan);
    let differences = |state: &Value| plan.differences(&before, state).unwrap();
    assert_eq!(differences(&good), Vec::<String>::new());

    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 16] = [
        ("net OLD: missing [R3.1]", |s| {
            s["snapshot"]["nets"]["OLD"] = json!(["R1.1", "R2.1"]);
        }),
        ("unexpected [R9.1]", |s| {
            s["snapshot"]["nets"]["OLD"] = json!(["R1.1", "R2.1", "R3.1", "R9.1"]);
        }),
        ("net $1N7: missing []", |s| {
            s["snapshot"]["nets"]["$1N7"] = json!(["R2.2"]);
        }),
        ("part R3: asked", |s| {
            s["snapshot"]["parts"]["R3"]["x"] = json!(305)
        }),
        ("part R3: asked", |s| {
            s["snapshot"]["parts"]["R3"]["supplier_part"] = json!("C25805");
        }),
        ("part R3: asked", |s| {
            s["details"]["R3"]["rotation"] = json!(270)
        }),
        ("part R3: asked", |s| {
            s["details"]["R3"]["mirror"] = json!(true)
        }),
        ("existing part R1 changed", |s| {
            s["snapshot"]["parts"]["R1"]["y"] = json!(105);
        }),
        ("existing part R1 changed", |s| {
            s["snapshot"]["parts"].as_object_mut().unwrap().remove("R1");
        }),
        ("existing part R2 was turned or relabelled", |s| {
            s["details"]["R2"]["rotation"] = json!(90);
        }),
        ("existing part R1 was turned or mirrored", |s| {
            s["details"]["R1"]["mirror"] = json!(true);
        }),
        ("unrequested part R4", |s| {
            s["snapshot"]["parts"]["R4"] = json!({});
        }),
        ("R1.2 is not marked no-connect", |s| {
            s["details"]["R1"]["noConnect"] = json!([]);
        }),
        ("R3 property \"Tolerance\": saved \"5%\"", |s| {
            s["details"]["R3"]["properties"]["Tolerance"] = json!("5%");
        }),
        ("the PCB changed (placements)", |s| {
            s["snapshot"]["placements"]["R1"] = json!({});
        }),
        ("the PCB changed (pcbNets)", |s| {
            s["snapshot"]["pcbNets"]["A"] = json!([]);
        }),
    ];
    for (expected, change) in cases {
        let mut state = good.clone();
        change(&mut state);
        let found = differences(&state);
        assert!(
            found.iter().any(|d| d.contains(expected)),
            "{expected}: {found:?}"
        );
    }
}

/// An LM358 already on the page: unit 1 at (300, 700), unit 2 at (500, 700), as `inspect.js` gives it.
fn amplifier() -> Value {
    let pin = |number: &str, x: f64, y: f64, side: &str, unit: f64| {
        json!({"pinNumber": number, "pinName": format!("P{number}"), "x": x, "y": y, "side": side,
            "bodyBBox": {"minX": unit - 20.5, "minY": 679.5, "maxX": unit + 20.5, "maxY": 720.5}})
    };
    let mut page = empty_page();
    page["snapshot"]["parts"]["U4"] = json!({
        "id": "a", "x": 300, "y": 700, "supplier_part": "C2059153", "subPart": "LM358.1",
        "pins": [pin("1", 340.0, 700.0, "right", 300.0), pin("3", 260.0, 690.0, "left", 300.0),
            pin("7", 540.0, 700.0, "right", 500.0), pin("5", 460.0, 690.0, "left", 500.0)],
        "units": [{"id": "a", "x": 300, "y": 700, "subPart": "LM358.1", "pins": ["1", "3"]},
            {"id": "b", "x": 500, "y": 700, "subPart": "LM358.2", "pins": ["7", "5"]}],
    });
    page["details"]["U4"] = json!({"rotation": 0, "mirror": false, "noConnect": [],
        "properties": {"Note": "old"}, "unitProperties": [{"Note": "old"}, {"Note": "old"}]});
    page
}

#[test]
fn every_unit_of_a_part_on_the_page_is_kept_clear() {
    let page = amplifier();
    let problems = |request: Value| plan_on(&page, request).problems;
    let at = |x: i32| json!({"parts": [{"designator": "R1", "lcsc": "C25804", "x": x, "y": 700}]});
    let hits = |found: &[String]| found.iter().any(|p| p.contains("R1 overlaps U4"));
    assert!(hits(&problems(at(300))));
    assert!(hits(&problems(at(500))));
    assert!(!hits(&problems(at(400)))); // between them there is room
    let wire = |y: i32| json!({"wires": [{"net": "A", "points": [[475, y], [525, y]]}]});
    let through = problems(wire(705));
    assert!(
        through.iter().any(|p| p.contains("runs through U4")),
        "{through:?}"
    );
    assert_eq!(problems(wire(800)), Vec::<String>::new());
}

#[test]
fn marks_and_properties_reach_every_unit() {
    let page = amplifier();
    let request = json!({"noConnect": ["U4.7"], "properties": {"U4": {"Note": "new"}}});
    let plan = plan_on(&page, request);
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(plan.script()["units"], json!({"U4": ["a", "b"]}));
    let mut after = page.clone();
    after["details"]["U4"] = json!({"rotation": 0, "mirror": false, "noConnect": ["7"],
        "properties": {"Note": "new"}, "unitProperties": [{"Note": "new"}, {"Note": "new"}]});
    assert_eq!(
        plan.differences(&page, &after).unwrap(),
        Vec::<String>::new()
    );
    after["details"]["U4"]["unitProperties"][1]["Note"] = json!("old");
    assert_eq!(
        plan.differences(&page, &after).unwrap(),
        ["U4 property \"Note\": saved \"old\""]
    );
}

#[test]
fn pins_left_open_are_listed() {
    let request = json!({
        "parts": pair(),
        "nets": [{"net": "A", "pins": ["R1.1"]}],
        "noConnect": ["R2.2"],
    });
    let blank = empty_page();
    let state = saved(&blank, &request, &plan_on(&blank, request.clone()));
    assert_eq!(
        open_ends(&state).unwrap(),
        json!({"unconnectedPins": ["R1.2 (2)", "R2.1 (1)"], "singlePinNets": {"A": ["R1.1"]}})
    );
}

#[test]
fn oversized_empty_and_misspelled_requests_are_refused_before_any_lookup() {
    assert!(edit(json!({})).check().is_err());
    let parts = |n: usize| {
        let part = |i| json!({"designator": format!("R{i}"), "lcsc": "C25804", "x": 0, "y": 0});
        edit(json!({"parts": (1..=n).map(part).collect::<Vec<_>>()}))
    };
    assert!(parts(MAX_PARTS).check().is_ok());
    assert!(parts(MAX_PARTS + 1).check().is_err());
    let pins = |n: usize| edit(json!({"nets": [{"net": "A", "pins": vec!["R1.1"; n]}]}));
    assert!(pins(MAX_WIRES).check().is_ok());
    assert!(pins(MAX_WIRES + 1).check().is_err());
    let mut wrong = parts(1);
    wrong.parts[0].lcsc = "25804".into();
    assert!(wrong.check().is_err());
    for typo in [
        json!({"part": []}),
        json!({"nets": [{"net": "A", "pins": [], "symbol": "power"}]}),
        json!({"parts": [{"designator": "R1", "lcsc": "C1", "x": 0, "y": 0, "rot": 90}]}),
    ] {
        assert!(serde_json::from_value::<SchematicEdit>(typo).is_err());
    }
}

#[test]
fn an_edit_says_what_parts_and_nets_do_not_show() {
    let first =
        json!({"parts": pair(), "noConnect": ["R1.1"], "properties": {"R1": {"Value": "10k"}}});
    let blank = empty_page();
    let before = saved(&blank, &first, &plan_on(&blank, first.clone()));
    let request = json!({
        "parts": [{"designator": "R3", "lcsc": "C25804", "x": 300, "y": 300, "rotation": 90}],
        "nets": [{"net": "GND", "pins": ["R2.1"], "as": "ground"}],
        "wires": [{"net": "GND", "points": ["R2.1", "R2.2"]}],
        "noConnect": ["R1.1", "R1.2"],
        "properties": {"R1": {"Value": "47k"}, "R2": {"Value": "1k"}, "R3": {"Value": "1k"}},
    });
    let plan = plan_on(&before, request.clone());
    let after = saved(&before, &request, &plan);
    let done = plan.beside_nets(&before, &after);
    let changed = done.properties.iter();
    let changed: Vec<_> = changed
        .map(|p| (p.part.as_str(), &p.before, p.after.as_str()))
        .collect();
    let (ten, none) = (Some(json!("10k")), Some(Value::Null));
    assert_eq!(
        changed,
        [
            ("R1", &ten, "47k"),
            ("R2", &none, "1k"),
            ("R3", &None, "1k")
        ]
    );
    assert_eq!(done.properties[0].supplier_part, "C25804");
    assert_eq!(done.no_connect, ["R1.2"]);
    assert_eq!((done.wires > 0, done.symbols), (true, 1));

    // What already is so was not done by this edit.
    let again = json!({"noConnect": ["R1.2"], "properties": {"R1": {"Value": "47k"}}});
    let plan = plan_on(&after, again);
    let done = plan.beside_nets(&after, &after);
    assert!(
        done.properties.is_empty() && done.no_connect.is_empty(),
        "{done:?}"
    );
    assert_eq!((done.wires, done.symbols), (0, 0));

    // Units can differ: the one that changed counts.
    let mut units = after.clone();
    units["details"]["R1"]["unitProperties"] = json!([{"Value": "9k"}, {"Value": "47k"}]);
    let plan = plan_on(&units, json!({"properties": {"R1": {"Value": "9k"}}}));
    let done = plan.beside_nets(&units, &units);
    assert_eq!(done.properties[0].before, Some(json!("47k")));
}
