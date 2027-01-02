use super::*;

/// The full testcase 1 drawing and the netlist it must give, written by pin number.
const CASE1: &str = include_str!("../../../../testcases/01-mcu-sht40-board/schematic.json");
/// What `resolve.js` answered for its parts on 4.1.128.
const LIBRARY: &str = include_str!("../../tests/fixtures/case1-library.json");

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn library() -> &'static Value {
    static READ: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| parse(LIBRARY));
    &READ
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
    Plan::new(&edit(request), state, library()).unwrap()
}

/// The page as the editor would save `plan`: connected by geometry the way 4.1.128 does it.
/// A wire object joins the pins at the ends of its pieces; objects join only by name, their own
/// or that of a symbol at an end.
fn saved(before: &Value, request: &Value, plan: &Plan) -> Value {
    let mut state = before.clone();
    let library = library();
    let script = plan.script();
    let removed_parts: BTreeSet<&str> = script["remove"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !removed_parts.is_empty() {
        let drop_names: Vec<String> = state["snapshot"]["parts"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, p)| {
                p["id"]
                    .as_str()
                    .is_some_and(|id| removed_parts.contains(id))
                    || p["units"].as_array().is_some_and(|us| {
                        us.iter().any(|u| {
                            u["id"]
                                .as_str()
                                .is_some_and(|id| removed_parts.contains(id))
                        })
                    })
            })
            .map(|(k, _)| k.clone())
            .collect();
        for name in drop_names {
            state["snapshot"]["parts"]
                .as_object_mut()
                .unwrap()
                .remove(&name);
            state["details"].as_object_mut().unwrap().remove(&name);
        }
    }
    for id in script["remove"]["wires"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        state["snapshot"]["wires"]
            .as_object_mut()
            .unwrap()
            .remove(id);
    }
    if let Some(syms) = script["remove"]["symbols"].as_object() {
        for id in syms.keys() {
            state["symbols"].as_object_mut().unwrap().remove(id);
        }
    }
    for part in edit(request.clone()).parts {
        let device = &library["library"][&part.lcsc];
        let mut own = device["pins"].clone();
        for pin in own.as_array_mut().unwrap() {
            let at = (pin["x"].as_f64().unwrap(), pin["y"].as_f64().unwrap());
            let (dx, dy) = pose(at, part.rotation, part.mirror);
            pin["x"] = json!(part.x + dx);
            pin["y"] = json!(part.y + dy);
        }
        let mut idx = 0usize;
        let id = loop {
            let cand = format!("p_{}_{idx}", part.designator);
            let used = state["snapshot"]["parts"]
                .as_object()
                .unwrap()
                .values()
                .any(|p| p["id"] == cand);
            if !used {
                break cand;
            }
            idx += 1;
        };
        state["snapshot"]["parts"][&part.designator] = json!({
            "id": id, "supplier_part": part.lcsc, "x": part.x, "y": part.y, "pins": own
        });
        state["details"][&part.designator] = json!({
            "rotation": part.rotation, "mirror": part.mirror, "properties": {}, "noConnect": [],
        });
    }
    let mut w_idx = 0usize;
    let old_wire_ids: BTreeSet<String> = before["snapshot"]["wires"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    for wire in script["wires"].as_array().unwrap() {
        let flat: Vec<f64> = wire["line"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|seg| seg.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()))
            .collect();
        let id = loop {
            let cand = format!("w_{w_idx}");
            w_idx += 1;
            if !old_wire_ids.contains(&cand) && state["snapshot"]["wires"].get(&cand).is_none() {
                break cand;
            }
        };
        state["snapshot"]["wires"][id] = json!({
            "line": flat,
            "net": wire["net"].as_str().unwrap_or_default(),
        });
    }
    let mut s_idx = 0usize;
    let old_sym_ids: BTreeSet<String> = before["symbols"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    for sym in script["symbols"].as_array().unwrap() {
        let id = loop {
            let cand = format!("s_{s_idx}");
            s_idx += 1;
            if !old_sym_ids.contains(&cand) && state["symbols"].get(&cand).is_none() {
                break cand;
            }
        };
        let x = sym["x"].as_f64().unwrap();
        let y = sym["y"].as_f64().unwrap();
        state["symbols"][id] = json!({
            "type": "netflag",
            "net": sym["net"],
            "x": x,
            "y": y,
            "rotation": sym["rotation"],
            "pins": [[x, y]],
        });
    }
    let mut pins: Vec<(String, Point)> = Vec::new();
    for (name, part) in state["snapshot"]["parts"].as_object().unwrap() {
        for pin in part["pins"].as_array().unwrap() {
            let at = (pin["x"].as_f64().unwrap(), pin["y"].as_f64().unwrap());
            pins.push((format!("{name}.{}", pin["pinNumber"].as_str().unwrap()), at));
        }
    }
    let sym_list: Vec<(String, Point)> = state["symbols"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|s| {
            let net = s["net"].as_str().unwrap_or_default().to_owned();
            s["pins"].as_array().unwrap().iter().map(move |p| {
                (
                    net.clone(),
                    (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()),
                )
            })
        })
        .collect();
    let mut nets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (i, (_, wire)) in state["snapshot"]["wires"]
        .as_object()
        .unwrap()
        .iter()
        .enumerate()
    {
        let flat: Vec<f64> = serde_json::from_value(wire["line"].clone()).unwrap();
        let ends = |at: Point| {
            flat.chunks_exact(4)
                .any(|c| same((c[0], c[1]), at) || same((c[2], c[3]), at))
        };
        let symbol = sym_list.iter().find(|(_, at)| ends(*at));
        let wire_net = wire["net"].as_str().filter(|n| !n.is_empty());
        let name = wire_net
            .or_else(|| symbol.map(|(n, _)| n.as_str()).filter(|n| !n.is_empty()))
            .map_or(format!("$1N{i}"), str::to_owned);
        let joined: Vec<String> = pins
            .iter()
            .filter(|(_, at)| ends(*at))
            .map(|(id, _)| id.clone())
            .collect();
        if !joined.is_empty() {
            nets.entry(name).or_default().extend(joined);
        }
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
        json!({"unconnectedPins": [], "singlePinNets": {}, "danglingWires": []})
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
        json!({"unconnectedPins": ["R1.2 (2)", "R2.1 (1)"], "singlePinNets": {"A": ["R1.1"]}, "danglingWires": []})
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

#[test]
fn removing_a_part_takes_its_exclusive_wires_and_symbols_and_warns_of_single_pin_net() {
    let initial = json!({
        "parts": pair(),
        "nets": [
            {"net": "CC1", "pins": ["R1.1", "R2.1"]},
            {"net": "GND", "pins": ["R1.2", "R2.2"], "as": "ground"}
        ]
    });
    let blank = empty_page();
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    let request = json!({"remove": ["R2"]});
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(
        plan.warning_texts(),
        vec![
            "R1.1 is left alone on net CC1",
            "R1.2 is left alone on net GND"
        ]
    );
    assert!(plan.warnings()[0].for_user.contains("CC1"));
    assert_eq!(plan.preview()["removes"]["parts"], json!(["R2"]));
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert!(after["snapshot"]["parts"].get("R2").is_none());
    assert_eq!(
        after["snapshot"]["parts"]["R1"],
        before["snapshot"]["parts"]["R1"]
    );
    assert_eq!(after["details"]["R1"], before["details"]["R1"]);
    assert_eq!(
        open_ends(&after).unwrap(),
        json!({
            "unconnectedPins": [],
            "singlePinNets": {"CC1": ["R1.1"], "GND": ["R1.2"]},
            "danglingWires": []
        })
    );
}

#[test]
fn replacing_a_removed_part_on_the_same_net_warns_about_pcb_not_single_pin() {
    let initial = json!({
        "parts": pair(),
        "nets": [{"net": "CC1", "pins": ["R1.1", "R2.1"]}]
    });
    let blank = empty_page();
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    let request = json!({
        "remove": ["R2"],
        "parts": [{"designator": "R2", "lcsc": "C23186", "x": 200, "y": 100}],
        "nets": [{"net": "CC1", "pins": ["R2.1"]}]
    });
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(
        plan.warning_texts(),
        vec!["R2 is removed and placed anew: the PCB sees a different part"]
    );
    assert!(plan.warnings()[0].for_user.contains("新器件"));
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        after["snapshot"]["parts"]["R2"]["supplier_part"],
        json!("C23186")
    );
    assert_eq!(after["snapshot"]["nets"]["CC1"], json!(["R1.1", "R2.1"]));
}

#[test]
fn disconnecting_one_pin_from_a_t_junction_keeps_the_other_two_joined() {
    // R1.2=(120,100), R2.1=(180,100), R3 at (150,200) rotated 90 -> R3.1=(150,180) facing down.
    // The branch to R3.1 has a corner so the walker must follow multi-piece branches to the joint.
    let initial = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100},
            {"designator": "R3", "lcsc": "C25804", "x": 150, "y": 200, "rotation": 90}
        ],
        "wires": [
            {"net": "CC1", "points": ["R1.2", [150, 100], "R2.1"]},
            {"net": "CC1", "points": [[150, 100], [150, 140], [160, 140], [160, 180], "R3.1"]}
        ]
    });
    let blank = empty_page();
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    // Disconnect R3.1 and connect it to a new net CC2 with a new resistor R4.
    let request = json!({
        "disconnect": ["R3.1"],
        "parts": [{"designator": "R4", "lcsc": "C25804", "x": 300, "y": 200}],
        "nets": [{"net": "CC2", "pins": ["R3.1", "R4.1"]}]
    });
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(plan.warnings, []);
    assert_eq!(plan.removal.redrawn.len(), 1);
    assert_eq!(
        plan.removal.redrawn[0].0.len(),
        2,
        "{:?}",
        plan.removal.redrawn
    );
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(after["snapshot"]["nets"]["CC1"], json!(["R1.2", "R2.1"]));
    assert_eq!(after["snapshot"]["nets"]["CC2"], json!(["R3.1", "R4.1"]));
    assert_eq!(
        after["snapshot"]["parts"]["R1"],
        before["snapshot"]["parts"]["R1"]
    );
    assert_eq!(
        after["snapshot"]["parts"]["R2"],
        before["snapshot"]["parts"]["R2"]
    );
    assert_eq!(
        after["snapshot"]["parts"]["R3"],
        before["snapshot"]["parts"]["R3"]
    );
    assert_eq!(open_ends(&after).unwrap()["danglingWires"], json!([]));
}

#[test]
fn disconnecting_a_named_two_pin_wire_relabels_the_kept_pin_and_warns() {
    let initial = json!({
        "parts": pair(),
        "wires": [{"net": "CC1", "points": ["R1.2", "R2.1"]}]
    });
    let blank = empty_page();
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    let request = json!({"disconnect": ["R2.1"]});
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(
        plan.warning_texts(),
        vec!["R1.2 is left alone on net CC1", "R2.1 is left unconnected"]
    );
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(after["snapshot"]["nets"], json!({"CC1": ["R1.2"]}));
    assert_eq!(
        open_ends(&after).unwrap()["singlePinNets"],
        json!({"CC1": ["R1.2"]})
    );
    assert!(
        open_ends(&after).unwrap()["unconnectedPins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "R2.1 (1)")
    );
}

#[test]
fn untouched_wire_losing_adjacent_symbol_is_redrawn_named_without_false_short() {
    // Regression: w1 (unnamed, on R1.2 + dead-end stub) meets w2 (unnamed, R2.1 + VCC symbol).
    // Cutting R2.1 deletes w2 and the VCC symbol; w1 must be redrawn as VCC rather than
    // relabelling R1.2 on top of w1 as an unnamed wire (which falsely tripped check_wires).
    let base = json!({"parts": pair()});
    let blank = empty_page();
    let mut before = saved(&blank, &base, &plan_on(&blank, base.clone()));
    before["snapshot"]["wires"] = json!({
        "w1": {"line": [120, 100, 150, 100, 150, 100, 150, 130], "net": ""},
        "w2": {"line": [150, 100, 180, 100, 180, 100, 180, 120], "net": ""}
    });
    before["symbols"] = json!({
        "sym1": {"type": "netflag", "net": "VCC", "x": 180, "y": 120, "rotation": 0, "pins": [[180, 120]]}
    });
    before["snapshot"]["nets"] = json!({"VCC": ["R1.2", "R2.1"]});

    let request = json!({"disconnect": ["R2.1"]});
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert!(
        plan.removal.wires.contains("w1"),
        "{:?}",
        plan.removal.wires
    );
    assert!(
        plan.removal.wires.contains("w2"),
        "{:?}",
        plan.removal.wires
    );
    assert!(plan.removal.symbols.contains_key("sym1"));
    assert!(
        plan.removal
            .redrawn
            .iter()
            .any(|(_, net)| net.as_deref() == Some("VCC")),
        "{:?}",
        plan.removal.redrawn
    );
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(after["snapshot"]["nets"], json!({"VCC": ["R1.2"]}));
}

#[test]
fn pins_joined_only_by_an_unnamed_wire_are_not_parted_unasked() {
    // R1.2=(120,100), R2.2=(120,200) on left; R3.1=(180,150) cut in middle;
    // R4.1=(240,100), R5.1=(240,200) on right; all joined by one unnamed wire `$1N1`.
    let parts = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "R2", "lcsc": "C25804", "x": 100, "y": 200},
            {"designator": "R3", "lcsc": "C25804", "x": 200, "y": 150},
            {"designator": "R4", "lcsc": "C25804", "x": 260, "y": 100},
            {"designator": "R5", "lcsc": "C25804", "x": 260, "y": 200}
        ]
    });
    let blank = empty_page();
    let mut before = saved(&blank, &parts, &plan_on(&blank, parts.clone()));
    before["snapshot"]["wires"] = json!({
        "w1": {
            "line": [
                120, 100, 150, 100,
                150, 100, 150, 150,
                120, 200, 150, 200,
                150, 200, 150, 150,
                150, 150, 180, 150,
                180, 150, 210, 150,
                210, 150, 210, 100,
                210, 100, 240, 100,
                210, 150, 210, 200,
                210, 200, 240, 200
            ],
            "net": ""
        }
    });
    before["snapshot"]["nets"] = json!({"$1N1": ["R1.2", "R2.2", "R3.1", "R4.1", "R5.1"]});

    let plan = plan_on(&before, json!({"disconnect": ["R3.1"]}));
    assert_eq!(plan.problems.len(), 1, "{:?}", plan.problems);
    assert!(
        plan.problems[0].contains("[R1.2 R2.2] from [R4.1 R5.1]"),
        "{:?}",
        plan.problems
    );
    // The part that sits in the middle, instead of its pin.
    let gone = plan_on(&before, json!({"remove": ["R3"]}));
    assert!(
        gone.problems[0].contains("would also part"),
        "{:?}",
        gone.problems
    );
    // At the end of the wire nobody else is parted.
    let end = plan_on(&before, json!({"disconnect": ["R1.2"]}));
    assert_eq!(end.problems, Vec::<String>::new());

    // As the refusal says: name them all, and those that stay get a name.
    let request = json!({
        "disconnect": ["R1.2", "R2.2", "R3.1", "R4.1", "R5.1"],
        "nets": [{"net": "SENSE", "pins": ["R1.2", "R2.2", "R4.1", "R5.1"]}]
    });
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        after["snapshot"]["nets"],
        json!({"SENSE": ["R1.2", "R2.2", "R4.1", "R5.1"]})
    );
}

#[test]
fn a_pin_in_the_middle_of_a_star_does_not_take_the_others_along() {
    // Two unnamed wires meet only at the pin that goes.
    let parts = json!({"parts": [
        {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
        {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100},
        {"designator": "R3", "lcsc": "C25804", "x": 100, "y": 200}
    ]});
    let blank = empty_page();
    let mut before = saved(&blank, &parts, &plan_on(&blank, parts.clone()));
    before["snapshot"]["wires"] = json!({"w1": {"line": [
        120, 100, 180, 100, 180, 100, 180, 200, 180, 200, 120, 200], "net": ""}});
    before["snapshot"]["nets"] =
        json!({"$1N1": ["R1.2", "R2.1", "R3.2"], "$2N1": ["U9.1", "U9.2"]});
    let plan = plan_on(&before, json!({"disconnect": ["R2.1"]}));
    assert_eq!(plan.problems.len(), 1, "{:?}", plan.problems);
    assert!(
        plan.problems[0].contains("[R1.2] from [R3.2]"),
        "{:?}",
        plan.problems
    );
}

#[test]
fn a_name_only_a_symbol_can_carry_is_refused_before_anything_is_deleted() {
    let base = json!({"parts": [
        {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
        {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100}
    ]});
    let blank = empty_page();
    let mut before = saved(&blank, &base, &plan_on(&blank, base.clone()));
    before["snapshot"]["wires"] = json!({"w1": {"line": [120, 100, 180, 100], "net": ""}});
    before["symbols"] = json!({
        "s1": {"type": "netflag", "net": "Vin", "x": 180, "y": 100, "rotation": 0, "pins": [[180, 100]]}
    });
    before["snapshot"]["nets"] = json!({"Vin": ["R1.2", "R2.1"]});
    let plan = plan_on(&before, json!({"disconnect": ["R2.1"]}));
    assert_eq!(plan.problems.len(), 1, "{:?}", plan.problems);
    assert!(
        plan.problems[0].contains("no wire drawn here can carry its name"),
        "{:?}",
        plan.problems
    );

    let request = json!({
        "disconnect": ["R1.2", "R2.1"],
        "nets": [{"net": "VIN", "pins": ["R1.2"]}]
    });
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    let after = saved(&before, &request, &plan);
    assert_eq!(after["snapshot"]["nets"], json!({"VIN": ["R1.2"]}));
}

#[test]
fn removing_unnamed_two_pin_wire_leaves_kept_pin_unconnected_and_warns() {
    let base = json!({"parts": pair()});
    let blank = empty_page();
    let mut before = saved(&blank, &base, &plan_on(&blank, base.clone()));
    before["snapshot"]["wires"] = json!({"w1": {"line": [120, 100, 180, 100], "net": ""}});
    before["snapshot"]["nets"] = json!({"$1N1": ["R1.2", "R2.1"]});

    let request = json!({"remove": ["R2"]});
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(plan.warning_texts(), vec!["R1.2 is left unconnected"]);
    let after = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(after["snapshot"]["nets"], json!({}));
    assert_eq!(after["snapshot"]["wires"], json!({}));
}

#[test]
fn dangling_wires_are_detected_and_warned_about() {
    let base = json!({"parts": pair()});
    let blank = empty_page();
    let mut page = saved(&blank, &base, &plan_on(&blank, base.clone()));
    page["snapshot"]["wires"] = json!({
        "w_float": {"line": [0, 0, 40, 0], "net": "FLOATING"},
        "w_stub": {"line": [120, 100, 150, 100], "net": ""},
        "w_label": {"line": [80, 100, 50, 100], "net": "OK_LBL"},
        "w_sym": {"line": [180, 100, 180, 120], "net": ""}
    });
    page["symbols"] = json!({
        "s1": {"type": "netflag", "net": "GND", "x": 180, "y": 120, "rotation": 0, "pins": [[180, 120]]}
    });
    page["snapshot"]["nets"] = json!({"OK_LBL": ["R1.1"], "GND": ["R2.1"]});
    let open = open_ends(&page).unwrap();
    assert_eq!(open["danglingWires"], json!(["(0, 0)", "(150, 100)"]));

    // Cutting a branch off an unnamed T-wire that already had a dead-end stub warns of the stub.
    let mut tee = saved(&blank, &base, &plan_on(&blank, base.clone()));
    tee["snapshot"]["wires"] = json!({
        "w1": {"line": [120, 100, 150, 100, 150, 100, 180, 100, 150, 100, 150, 140], "net": ""}
    });
    tee["snapshot"]["nets"] = json!({"$1N1": ["R1.2", "R2.1"]});
    let plan = plan_on(&tee, json!({"disconnect": ["R2.1"]}));
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(
        plan.warning_texts(),
        [
            "R1.2 is left unconnected",
            "R2.1 is left unconnected",
            "dangling wire left at (150, 140)"
        ]
    );
    let after = saved(&tee, &json!({"disconnect": ["R2.1"]}), &plan);
    assert_eq!(
        open_ends(&after).unwrap()["danglingWires"],
        json!(["(150, 140)"])
    );
}

#[test]
fn invalid_removals_and_touching_pins_are_refused() {
    let base = json!({"parts": pair()});
    let blank = empty_page();
    let mut page = saved(&blank, &base, &plan_on(&blank, base.clone()));
    // Move R2 so R2.1 sits directly on R1.2 at (120, 100) without a wire.
    for pin in page["snapshot"]["parts"]["R2"]["pins"]
        .as_array_mut()
        .unwrap()
    {
        if pin["pinNumber"] == "1" {
            pin["x"] = json!(120.0);
        }
    }
    page["snapshot"]["nets"] = json!({"SHORT": ["R1.2", "R2.1"]});
    let plan = plan_on(
        &page,
        json!({"remove": ["R9"], "disconnect": ["R1.1", "R2.1", "R9.1"]}),
    );
    for expected in [
        "remove: no part R9 on this page",
        "R1.1 is not connected",
        "R2.1 touches R1.2 without a wire between them",
        "no part R9 on this page",
    ] {
        assert!(
            plan.problems.iter().any(|p| p.contains(expected)),
            "{expected}: {:?}",
            plan.problems
        );
    }
}

#[test]
fn removing_a_multi_unit_part_deletes_every_unit_id() {
    let page = amplifier();
    let plan = plan_on(&page, json!({"remove": ["U4"]}));
    assert_eq!(plan.problems, Vec::<String>::new());
    assert_eq!(plan.script()["remove"]["parts"], json!(["a", "b"]));
    let after = saved(&page, &json!({"remove": ["U4"]}), &plan);
    assert_eq!(
        plan.differences(&page, &after).unwrap(),
        Vec::<String>::new()
    );
    assert!(after["snapshot"]["parts"].get("U4").is_none());
}

#[test]
fn untouched_parts_wires_and_symbols_must_not_change_during_removal() {
    let initial = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100},
            {"designator": "R3", "lcsc": "C25804", "x": 300, "y": 200}
        ],
        "nets": [
            {"net": "A", "pins": ["R1.1", "R2.1"]},
            {"net": "GND", "pins": ["R1.2", "R3.2"], "as": "ground"}
        ]
    });
    let blank = empty_page();
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    let request = json!({"remove": ["R2"]});
    let plan = plan_on(&before, request.clone());
    let good = saved(&before, &request, &plan);
    assert_eq!(
        plan.differences(&before, &good).unwrap(),
        Vec::<String>::new()
    );

    let removed_wire = plan.removal.wires.iter().next().unwrap().clone();
    let kept_wire = before["snapshot"]["wires"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| !plan.removal.wires.contains(*id))
        .unwrap()
        .clone();
    let kept_symbol = before["symbols"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();

    let mut bad = good.clone();
    bad["snapshot"]["parts"]["R2"] = before["snapshot"]["parts"]["R2"].clone();
    assert!(
        plan.differences(&before, &bad)
            .unwrap()
            .iter()
            .any(|d| d.contains("part R2 is still there"))
    );

    let mut bad = good.clone();
    bad["snapshot"]["wires"][&removed_wire] = before["snapshot"]["wires"][&removed_wire].clone();
    assert!(
        plan.differences(&before, &bad)
            .unwrap()
            .iter()
            .any(|d| d.contains(&format!("wire {removed_wire} is still there")))
    );

    let mut bad = good.clone();
    bad["snapshot"]["wires"][&kept_wire]["line"][0] = json!(999.0);
    assert!(
        plan.differences(&before, &bad)
            .unwrap()
            .iter()
            .any(|d| d.contains(&format!("wire {kept_wire} changed")))
    );

    let mut bad = good.clone();
    bad["symbols"][&kept_symbol]["x"] = json!(999.0);
    assert!(
        plan.differences(&before, &bad)
            .unwrap()
            .iter()
            .any(|d| d.contains(&format!("symbol {kept_symbol} changed")))
    );

    let mut bad = good.clone();
    bad["symbols"]["extra_sym"] =
        json!({"type": "netflag", "net": "GND", "x": 0, "y": 0, "rotation": 0, "pins": [[0, 0]]});
    assert!(
        plan.differences(&before, &bad)
            .unwrap()
            .iter()
            .any(|d| d.contains("expected 0 new symbol(s), saved 1"))
    );

    let mut bad = good.clone();
    bad["details"]["R3"]["rotation"] = json!(90);
    assert!(
        plan.differences(&before, &bad)
            .unwrap()
            .iter()
            .any(|d| d.contains("existing part R3 was turned or relabelled"))
    );
}

#[test]
fn replacing_a_part_treats_its_properties_and_no_connect_as_new() {
    let blank = empty_page();
    let initial = json!({
        "parts": [{"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100}],
        "nets": [{"net": "SIG", "pins": ["R1.1"]}],
        "noConnect": ["R1.2"],
        "properties": {"R1": {"Value": "10k"}},
    });
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    let replace = json!({
        "remove": ["R1"],
        "parts": [{"designator": "R1", "lcsc": "C23186", "x": 100, "y": 100}],
        "nets": [{"net": "SIG", "pins": ["R1.1"]}],
        "noConnect": ["R1.2"],
        "properties": {"R1": {"Value": "10k"}},
    });
    let plan = plan_on(&before, replace.clone());
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    let after = saved(&before, &replace, &plan);
    let beside = plan.beside_nets(&before, &after);
    assert_eq!(beside.properties.len(), 1);
    assert_eq!(beside.properties[0].before, None);
    assert_eq!(beside.properties[0].supplier_part, json!("C23186"));
    assert_eq!(beside.no_connect, ["R1.2"]);
}

/// Small numbers from a fixed seed, so that a failure shows again.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// A page with five parts and up to four wires, on a grid of 5 by 5 points, as the editor keeps
/// it: wires that touch are one object, and pins and symbols are on a wire where a piece of it
/// ends. Pieces may cross each other and pins in the middle. A wire has its name from itself, from
/// its symbols, or has none.
fn scribble(dice: &mut Dice) -> Value {
    const SIDE: usize = 5;
    let at = |v: usize| ((v % SIDE * 100) as f64, (v / SIDE * 100) as f64);
    let mut page = empty_page();
    let mut owner = [None; SIDE * SIDE];
    // Points that a piece passes: whether it is upright. No wire may end there.
    let mut passed: BTreeMap<usize, bool> = BTreeMap::new();
    for w in 0..4 {
        let free = |v: &usize| owner[*v].is_none() && !passed.contains_key(v);
        let free: Vec<usize> = (0..owner.len()).filter(free).collect();
        let mut on = vec![free[dice.below(free.len())]];
        let mut line: Vec<[f64; 4]> = Vec::new();
        for _ in 0..dice.below(10) {
            let from = on[dice.below(on.len())];
            let (upright, length) = (dice.below(2) == 1, 1 + dice.below(2));
            let (step, along) = if upright {
                (SIDE, from / SIDE)
            } else {
                (1, from % SIDE)
            };
            if along + length >= SIDE {
                continue;
            }
            let (middle, to) = (from + step, from + step * length);
            let taken = |v: usize| owner[v].is_some_and(|o| o != w) || passed.contains_key(&v);
            let crosses = length == 1
                || owner[middle].is_none()
                    && !on.contains(&middle)
                    && passed.get(&middle) != Some(&upright);
            let (a, b) = (at(from), at(to));
            let piece = [a.0, a.1, b.0, b.1];
            if taken(to) || !crosses || line.contains(&piece) {
                continue;
            }
            if length == 2 {
                passed.insert(middle, upright);
            }
            line.push(piece);
            on.push(to);
            for &v in &on {
                owner[v] = Some(w);
            }
        }
        if line.is_empty() {
            continue;
        }
        let name = ["", "", "A", "B"][dice.below(4)];
        // A wire drawn by a program does not become one with the wire it ends on, but for the name.
        let apart = match name {
            "" => line.len(),
            _ => 1 + dice.below(line.len()),
        };
        for (half, line) in ["", "b"].iter().zip([&line[..apart], &line[apart..]]) {
            if !line.is_empty() {
                page["snapshot"]["wires"][format!("w{w}{half}")] =
                    json!({"line": line.concat(), "net": name});
            }
        }
        if name.is_empty() && dice.below(2) == 0 {
            let net = ["GND", "VCC", "A"][dice.below(3)];
            for s in 0..=dice.below(2) {
                let (x, y) = at(on[dice.below(on.len())]);
                page["symbols"][format!("s{w}{s}")] = json!({"type": "netflag", "net": net,
                    "x": x, "y": y, "rotation": 0, "pins": [[x, y]]});
            }
        }
    }
    for name in ["R1", "R2", "R3", "R4", "R5"] {
        let mut pin = |number: &str| {
            let (x, y) = at(dice.below(owner.len()));
            let side = ["left", "right", "top", "bottom"][dice.below(4)];
            json!({"pinNumber": number, "pinName": "", "x": x, "y": y, "side": side})
        };
        page["snapshot"]["parts"][name] =
            json!({"id": name, "x": 0, "y": 0, "pins": [pin("1"), pin("2")]});
        page["details"][name] = json!({"rotation": 0, "mirror": false, "noConnect": []});
    }
    // The rules that say what is connected after an edit say it of this page too.
    let nothing = json!({});
    saved(&page, &nothing, &plan_on(&page, nothing.clone()))
}

#[test]
fn whatever_is_cut_the_other_pins_keep_their_nets() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let (mut drawn, mut refused) = (0, 0);
    for round in 0..3000 {
        let page = scribble(&mut dice);
        let before = net_table(&page["snapshot"]["nets"]).unwrap();
        let (mut remove, mut disconnect) = (Vec::new(), Vec::new());
        let mut cut: BTreeSet<String> = BTreeSet::new();
        for name in ["R1", "R2", "R3", "R4", "R5"] {
            let pin = format!("{name}.1");
            match dice.below(6) {
                0 => {
                    cut.extend([pin, format!("{name}.2")]);
                    remove.push(name);
                }
                1 if before.values().any(|pins| pins.contains(&pin)) => {
                    cut.insert(pin.clone());
                    disconnect.push(pin);
                }
                _ => {}
            }
        }
        if cut.is_empty() {
            continue;
        }
        let request = json!({"remove": remove, "disconnect": disconnect});
        let plan = plan_on(&page, request.clone());
        let told = || {
            let (parts, wires) = (&page["snapshot"]["parts"], &page["snapshot"]["wires"]);
            let symbols = &page["symbols"];
            format!("{round}: {request} on {parts} {wires} {symbols}: {plan:?}")
        };
        if !plan.problems.is_empty() {
            // Only for pins at one point, and for pins that one wire without a name holds.
            let apart = |problem: &String| {
                problem.contains("touches")
                    || problem.contains("runs over")
                    || problem.contains("would also part")
            };
            assert!(plan.problems.iter().all(apart), "{}", told());
            refused += 1;
            continue;
        }
        drawn += 1;
        let after = saved(&page, &request, &plan);
        assert_eq!(
            plan.differences(&page, &after).unwrap(),
            Vec::<String>::new(),
            "{}",
            told()
        );
        let now = net_table(&after["snapshot"]["nets"]).unwrap();
        let nothing = BTreeSet::new();
        for (net, pins) in &before {
            let stay: BTreeSet<String> = pins.difference(&cut).cloned().collect();
            if !net.starts_with('$') {
                assert_eq!(now.get(net).unwrap_or(&nothing), &stay, "{}", told());
            } else if stay.len() > 1 {
                assert!(now.values().any(|pins| *pins == stay), "{}", told());
            } else if let Some(alone) = stay.first().filter(|_| pins.len() > 1) {
                let said = format!("{alone} is left unconnected");
                assert!(plan.warning_texts().contains(&said.as_str()), "{}", told());
            }
        }
        let wires = wires(&after["snapshot"]).unwrap();
        let ends: Vec<Point> = wires
            .iter()
            .flat_map(|w| &w.pieces)
            .flat_map(|&(a, b)| [a, b])
            .collect();
        for symbol in object(&after["symbols"]).unwrap().values() {
            let at: Vec<Point> = serde_json::from_value(symbol["pins"].clone()).unwrap();
            let held = ends.iter().any(|&end| same(end, at[0]));
            assert!(held, "a symbol hangs on nothing: {}", told());
        }
        let dangling = |state: &Value| removal::dangling_wires(state).unwrap().len();
        assert!(dangling(&after) <= dangling(&page), "{}", told());
    }
    assert!(drawn > 3 * refused && refused > 0, "{drawn} {refused}");
}

/// R1.2 at (120, 100) and R2.1 at (180, 100) with this wire and these symbols on them.
fn joined(wire: Value, symbols: Value, nets: Value) -> Value {
    let base = json!({"parts": pair()});
    let blank = empty_page();
    let mut page = saved(&blank, &base, &plan_on(&blank, base.clone()));
    page["snapshot"]["wires"] = json!({ "w1": wire });
    page["symbols"] = symbols;
    page["snapshot"]["nets"] = nets;
    page
}

/// A symbol right on a pin connects by a wire only, so it holds nothing once that wire is cut.
#[test]
fn a_symbol_on_a_pin_that_stays_goes_with_the_wire_and_a_label_takes_its_place() {
    // The last piece has no length: the editor puts one under a symbol set on a pin.
    let page = joined(
        json!({"line": [120, 100, 180, 100, 120, 100, 120, 100], "net": ""}),
        json!({"s1": {"type": "netflag", "net": "GND", "x": 120, "y": 100, "rotation": 0,
            "pins": [[120, 100]]}}),
        json!({"GND": ["R1.2", "R2.1"]}),
    );
    let request = json!({"disconnect": ["R2.1"]});
    let plan = plan_on(&page, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    let after = saved(&page, &request, &plan);
    assert_eq!(after["snapshot"]["nets"], json!({"GND": ["R1.2"]}));
    assert_eq!(after["symbols"], json!({}));
    assert_eq!(
        plan.differences(&page, &after).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn a_part_can_go_though_its_pin_touches_one_that_stays() {
    let mut page = joined(
        json!({"line": [120, 100, 120, 200], "net": "A"}),
        json!({"s1": {"type": "netport", "net": "A", "x": 120, "y": 200, "rotation": 0,
            "pins": [[120, 200]]}}),
        json!({"A": ["R1.2", "R2.1"]}),
    );
    for pin in page["snapshot"]["parts"]["R2"]["pins"]
        .as_array_mut()
        .unwrap()
    {
        if pin["pinNumber"] == "1" {
            pin["x"] = json!(120);
        }
    }
    let plan = plan_on(&page, json!({"disconnect": ["R2.1"]}));
    assert!(
        plan.problems[0].contains("touches R1.2"),
        "{:?}",
        plan.problems
    );
    let request = json!({"remove": ["R2"]});
    let plan = plan_on(&page, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    let after = saved(&page, &request, &plan);
    assert_eq!(after["snapshot"]["wires"], page["snapshot"]["wires"]);
    assert_eq!(after["symbols"], page["symbols"]);
    assert_eq!(after["snapshot"]["nets"], json!({"A": ["R1.2"]}));
}

/// A block on the page has many pins and is no part: it must not go with the wire on one of them.
#[test]
fn a_wire_to_a_symbol_that_joins_more_is_not_cut() {
    for kind in ["block_symbol", "short_symbol"] {
        let page = joined(
            json!({"line": [180, 100, 150, 100, 150, 100, 150, 150], "net": "A"}),
            json!({"b1": {"type": kind, "net": "", "x": 150, "y": 180, "rotation": 0,
                "pins": [[150, 150], [150, 210]]}}),
            json!({"A": ["R2.1"]}),
        );
        let plan = plan_on(&page, json!({"remove": ["R2"]}));
        assert_eq!(plan.problems.len(), 1, "{:?}", plan.problems);
        let said = format!("ends on a {kind} at (150, 150)");
        assert!(plan.problems[0].contains(&said), "{:?}", plan.problems);
        assert!(plan.removal.symbols.is_empty());
    }
    // A wire between two blocks touches no part and leads somewhere all the same.
    let mut page = empty_page();
    page["snapshot"]["wires"] = json!({"w1": {"line": [0, 0, 50, 0], "net": ""}});
    page["symbols"] = json!({"b1": {"type": "block_symbol", "pins": [[0, 0]]},
        "b2": {"type": "block_symbol", "pins": [[50, 0]]}});
    assert_eq!(open_ends(&page).unwrap()["danglingWires"], json!([]));
}

/// A wire whose end is on another is joined to it by the editor, measured on 4.1.128.
#[test]
fn a_wire_that_a_new_one_was_joined_to_is_still_there() {
    let initial = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100},
            {"designator": "R3", "lcsc": "C25804", "x": 100, "y": 300}
        ],
        "nets": [{"net": "B", "pins": ["R3.1", "R3.2"]}],
        "wires": [{"net": "A", "points": ["R1.2", "R2.1"]}]
    });
    let blank = empty_page();
    let before = saved(&blank, &initial, &plan_on(&blank, initial.clone()));
    let request = json!({
        "disconnect": ["R3.2"],
        "wires": [{"net": "A", "points": ["R3.2", [150, 300], [150, 100]]}]
    });
    let plan = plan_on(&before, request.clone());
    assert_eq!(plan.problems, Vec::<String>::new());
    let mut after = saved(&before, &request, &plan);
    let wires = after["snapshot"]["wires"].as_object_mut().unwrap();
    wires.retain(|_, wire| wire["net"] != "A");
    let one = json!({"net": "A", "line": [120, 100, 150, 100, 150, 100, 180, 100,
        120, 300, 150, 300, 150, 300, 150, 100]});
    wires.insert("joined".to_owned(), one);
    assert_eq!(
        plan.differences(&before, &after).unwrap(),
        Vec::<String>::new()
    );
    // Not when a piece of it is missing, or it is on another net.
    for (at, value) in [("line", json!([120, 100, 150, 100])), ("net", json!("C"))] {
        let mut bad = after.clone();
        bad["snapshot"]["wires"]["joined"][at] = value;
        let found = plan.differences(&before, &bad).unwrap();
        assert!(found[0].contains("changed, which was not"), "{found:?}");
    }
}

#[test]
fn what_is_on_other_pages_is_said() {
    let mut page = amplifier();
    page["snapshot"]["nets"]["SENSE"] = json!(["R7.1", "U4.9"]);
    let plan = plan_on(&page, json!({"remove": ["U4"]}));
    let said = "U4 goes from this page only: its pins U4.9 are on another page";
    assert!(
        plan.warning_texts().contains(&said),
        "{:?}",
        plan.warning_texts()
    );

    // The wire's own name will not do either, if people gave it one that cannot be drawn.
    let page = joined(
        json!({"line": [80, 100, 80, 50, 80, 50, 120, 50, 120, 50, 180, 50, 120, 100, 120, 50, 180, 50, 180, 100],
            "net": "Vbat"}),
        json!({}),
        json!({"Vbat": ["R1.1", "R1.2", "R2.1"]}),
    );
    let plan = plan_on(&page, json!({"disconnect": ["R2.1"]}));
    assert!(
        plan.problems[0].starts_with("net \"Vbat\" cannot be cut in part"),
        "{:?}",
        plan.problems
    );

    // The advice to give the net a new name here would part the pins over there.
    let page = joined(
        json!({"line": [120, 100, 180, 100], "net": ""}),
        json!({"s1": {"type": "netflag", "net": "Vin", "x": 180, "y": 100, "rotation": 0,
            "pins": [[180, 100]]}}),
        json!({"Vin": ["R1.2", "R2.1", "U9.1"]}),
    );
    let plan = plan_on(&page, json!({"disconnect": ["R2.1"]}));
    assert!(
        plan.problems[0].ends_with("which parts them from U9.1 on other pages"),
        "{:?}",
        plan.problems
    );
}

#[test]
fn a_label_that_finds_no_room_says_where_it_comes_from() {
    let page = joined(
        json!({"line": [120, 100, 180, 100], "net": "SENSOR_OUT"}),
        json!({}),
        json!({"SENSOR_OUT": ["R1.2", "R2.1"]}),
    );
    let plan = plan_on(&page, json!({"disconnect": ["R2.1"]}));
    let why = "a label for R1.2, whose wire is cut: name R1.2 in disconnect and wire it yourself";
    assert!(
        plan.problems.iter().all(|p| p.contains(why)),
        "{:?}",
        plan.problems
    );
    let request = json!({
        "disconnect": ["R1.2", "R2.1"],
        "wires": [{"net": "SENSOR_OUT", "points": ["R1.2", [120, 200]]}]
    });
    assert_eq!(plan_on(&page, request).problems, Vec::<String>::new());
}
