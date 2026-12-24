//! Object fingerprints for evidence (#357 step 3): from one checked readback, a SHA-256 for each
//! circuit object a conclusion can rest on, so the host expires only the evidence whose objects
//! changed. A fingerprint covers what a conclusion could depend on and nothing that moves without
//! changing the design (primitive IDs, a symbol's place on the sheet).
use nexteda_plugin_sdk::{ObjectFingerprintResponse, canonical_sha256};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Why a kind cannot be fingerprinted from the readback yet.
const NOT_READ_BACK: &[(&str, &str)] = &[
    (
        "silk",
        "silkscreen is not in the JLCEDA readback yet (#357 step 3b)",
    ),
    (
        "rule",
        "design rules are not in the JLCEDA readback yet (#357 step 3b)",
    ),
];

/// Kinds that need the board geometry readback: a part's footprint and pads, a via's net, traces
/// and poured copper. A kind either always uses it or never does, so the same board gives the same
/// fingerprint whatever else is asked in the same call.
const GEOMETRY_KINDS: &[&str] = &["part", "via", "vias", "tracks", "pour"];

/// A part's properties (value, name, footprint text and the rest) come from a second read,
/// `inspect`, which the plain readback does not carry.
pub(crate) fn needs_properties(keys: &[String]) -> bool {
    keys.iter().any(|k| k.starts_with("part:"))
}

/// The stackup comes from the design check's read (`check.js`), which also runs ERC and DRC.
pub(crate) fn needs_stackup(keys: &[String]) -> bool {
    keys.iter().any(|k| k.starts_with("stackup:"))
}

pub(crate) fn needs_geometry(keys: &[String]) -> bool {
    keys.iter().any(|k| {
        k.split_once(':')
            .is_some_and(|(kind, _)| GEOMETRY_KINDS.contains(&kind))
    })
}

/// What the geometry readback adds: the snapshot with each placement's `footprint` and `pads` and
/// each via's `net` filled in, and the PCB tables (`traces`, `planes`, `vias`, `incomplete`);
/// with `details`, each schematic part's properties from `inspect`.
#[derive(Clone, Copy)]
pub(crate) struct Board<'a> {
    pub(crate) snapshot: &'a Value,
    pub(crate) pcb: &'a Value,
    pub(crate) details: Option<&'a Value>,
}

/// What `fingerprint` reads: the plain snapshot, the geometry readback if read, and the stackup
/// from the design check if read.
#[derive(Clone, Copy)]
pub(crate) struct Reads<'a> {
    pub(crate) snapshot: &'a Value,
    pub(crate) board: Option<Board<'a>>,
    pub(crate) stack: Option<&'a Value>,
}

/// Fingerprint `keys` from a snapshot (`parts`, `nets`, `placements`, `vias`, `pcbNets`) and, when
/// read, the board geometry.
pub(crate) fn fingerprint(reads: Reads<'_>, keys: &[String]) -> ObjectFingerprintResponse {
    let mut out = ObjectFingerprintResponse::default();
    for key in keys {
        match one(reads, key) {
            Ok(fp) => {
                out.objects.insert(key.clone(), fp);
            }
            Err(reason) => {
                out.unknown.insert(key.clone(), reason);
            }
        }
    }
    out
}

fn one(reads: Reads<'_>, key: &str) -> Result<String, String> {
    let (snapshot, board) = (reads.snapshot, reads.board);
    let (kind, name) = key
        .split_once(':')
        .ok_or_else(|| "not a kind:name key".to_owned())?;
    if let Some((_, why)) = NOT_READ_BACK.iter().find(|(k, _)| *k == kind) {
        return Err((*why).to_owned());
    }
    let needs = GEOMETRY_KINDS.contains(&kind);
    let board = board.filter(|_| needs);
    if needs && board.is_none() {
        return Err("the board geometry was not read".to_owned());
    }
    let pcb = board.map(|b| b.pcb);
    let value = match kind {
        "part" => part(snapshot, board, name)?,
        "placement" => row(&snapshot["placements"], name, "placement").map(
            |p| json!({"x":p["x"], "y":p["y"], "rotation":p["rotation"], "layer":p["layer"]}),
        )?,
        "net" => net(snapshot, name)?,
        "via" => {
            let v = row(&board.map_or(snapshot, |b| b.snapshot)["vias"], name, "via")?;
            json!({"x":v["x"], "y":v["y"], "hole":v["hole"], "net":v["net"], "diameter":v["diameter"]})
        }
        "vias" => net_rows(pcb, "vias", name, key, &["id"])?,
        "tracks" => net_rows(pcb, "traces", name, key, &["id"])?,
        "pour" => pour(pcb, name)?,
        "stackup" => {
            if name != "board" {
                return Err("name the stackup as stackup:board".to_owned());
            }
            // Layers, materials, thicknesses and the unit, as the editor's stackup reports them.
            reads
                .stack
                .filter(|s| s.is_object())
                .cloned()
                .ok_or_else(|| "the stackup was not read".to_owned())?
        }
        other => return Err(format!("the JLCEDA adapter does not read {other} objects")),
    };
    canonical_sha256(&json!({ "key": key, "value": value })).map_err(|e| format!("{e:#}"))
}

fn row<'a>(table: &'a Value, name: &str, noun: &str) -> Result<&'a Value, String> {
    table
        .get(name)
        .filter(|v| v.is_object())
        .ok_or_else(|| format!("no {noun} {name} on this board"))
}

/// A part: its supplier part, supplier, unit and pins, the net of every pin on the schematic and on
/// the PCB (a part moved to another net expires the conclusions that rest on it), and its footprint
/// with each pad's number, net and layer. Where it sits does not count: that is `placement:`.
fn part(snapshot: &Value, board: Option<Board<'_>>, name: &str) -> Result<Value, String> {
    let sch = snapshot["parts"].get(name).filter(|v| v.is_object());
    let pcb = snapshot["placements"].get(name).filter(|v| v.is_object());
    if sch.is_none() && pcb.is_none() {
        return Err(format!("no part {name} on this board"));
    }
    let details = board
        .and_then(|b| b.details)
        .ok_or_else(|| "the part properties were not read".to_owned())?;
    // A part that is only on the PCB has no schematic properties.
    let properties = match (sch, details.get(name)) {
        (None, _) => Value::Null,
        (Some(_), Some(d)) if d["properties"].is_object() => {
            d.get("unitProperties").unwrap_or(&d["properties"]).clone()
        }
        (Some(_), _) => return Err(format!("the properties of {name} were not read")),
    };
    let pins: Vec<Value> = sch
        .and_then(|p| p["pins"].as_array())
        .map(|pins| {
            pins.iter()
                .map(|p| json!({"number":p["pinNumber"], "name":p["pinName"]}))
                .collect()
        })
        .unwrap_or_default();
    let mut value = json!({
        "supplierPart": sch.map(|p| p["supplier_part"].clone()),
        "supplier": sch.map(|p| p["supplier"].clone()),
        "subPart": sch.map(|p| p["subPart"].clone()),
        "pins": pins,
        "schematicNets": pin_nets(&snapshot["nets"], name),
        "pcbNets": pin_nets(&snapshot["pcbNets"], name),
        "onPcb": pcb.is_some(),
        "footprint": board.map(|b| footprint(&b.snapshot["placements"], name)),
        "properties": properties,
    });
    // Only for a part drawn as several units, so that every other fingerprint stays as it was.
    if let Some(units) = sch.and_then(|p| p["units"].as_array()) {
        value["units"] = units
            .iter()
            .map(|u| json!({"subPart":u["subPart"], "pins":u["pins"]}))
            .collect();
    }
    Ok(value)
}

fn footprint(placements: &Value, name: &str) -> Value {
    let Some(row) = placements.get(name).filter(|v| v.is_object()) else {
        return Value::Null;
    };
    let mut pads: Vec<Value> = row["pads"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| json!({"number":p["padNumber"], "net":p["net"], "layer":p["layer"]}))
        .collect();
    pads.sort_by_key(|p| p.to_string());
    json!({"name": row["footprint"], "pads": pads})
}

/// `R5.1` → net, for every pin of `part` in a PADS net table.
fn pin_nets(nets: &Value, part: &str) -> BTreeMap<String, String> {
    let prefix = format!("{part}.");
    let mut out = BTreeMap::new();
    for (net, pins) in nets.as_object().into_iter().flatten() {
        for pin in pins
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(number) = pin.strip_prefix(&prefix) {
                out.insert(number.to_owned(), net.clone());
            }
        }
    }
    out
}

fn net(snapshot: &Value, name: &str) -> Result<Value, String> {
    let pins = |table: &Value| -> Option<BTreeSet<String>> {
        table.get(name).and_then(Value::as_array).map(|pins| {
            pins.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
    };
    let (sch, pcb) = (pins(&snapshot["nets"]), pins(&snapshot["pcbNets"]));
    if sch.is_none() && pcb.is_none() {
        return Err(format!("no net {name} on this board"));
    }
    Ok(json!({ "schematic": sch, "pcb": pcb }))
}

/// Every row of a geometry table on `net`, without the fields named in `drop`, in a stable order.
fn net_rows(
    geometry: Option<&Value>,
    table: &str,
    rest: &str,
    key: &str,
    drop: &[&str],
) -> Result<Value, String> {
    let net = rest
        .strip_prefix("net:")
        .ok_or_else(|| format!("{key}: name it as net:<net name>"))?;
    let geometry = geometry.ok_or_else(|| "the board geometry was not read".to_owned())?;
    let rows = geometry[table]
        .as_array()
        .ok_or_else(|| format!("the board geometry has no {table}"))?;
    let mut picked: Vec<String> = rows
        .iter()
        .filter(|r| r["net"].as_str() == Some(net))
        .map(|r| {
            let mut r: Map<String, Value> = r.as_object().cloned().unwrap_or_default();
            for field in drop {
                r.remove(*field);
            }
            canonical_sha256(&Value::Object(r)).unwrap_or_default()
        })
        .collect();
    // Same copper, whatever order the editor lists it in or IDs it carries.
    picked.sort();
    Ok(json!(picked))
}

/// `pour:<net>:<layer>`: the copper of `net` poured on `layer`, as last poured.
fn pour(geometry: Option<&Value>, name: &str) -> Result<Value, String> {
    let (net, layer) = name
        .rsplit_once(':')
        .ok_or_else(|| "name a pour as pour:<net>:<layer>".to_owned())?;
    let geometry = geometry.ok_or_else(|| "the board geometry was not read".to_owned())?;
    let planes = geometry["planes"]
        .as_array()
        .ok_or_else(|| "the board geometry has no planes".to_owned())?;
    let mut picked: Vec<String> = planes
        .iter()
        .filter(|p| p["net"].as_str() == Some(net) && p["layer"].as_str() == Some(layer))
        .map(|p| {
            let mut p: Map<String, Value> = p.as_object().cloned().unwrap_or_default();
            p.remove("id");
            canonical_sha256(&Value::Object(p)).unwrap_or_default()
        })
        .collect();
    picked.sort();
    for row in geometry["incomplete"].as_array().into_iter().flatten() {
        if row["layer"].as_str() != Some(layer) {
            continue;
        }
        match row["kind"].as_str() {
            Some("planeLayer") => {
                return Err(format!(
                    "{layer} is a negative plane layer, whose copper the editor does not report"
                ));
            }
            Some("unpouredCopper") if row["net"].as_str() == Some(net) => {
                return Err(format!(
                    "the copper of {net} on {layer} is not poured, so its shape is unknown"
                ));
            }
            _ => {}
        }
    }
    Ok(json!(picked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> Value {
        json!({
            "parts": {
                "R5": {"id":"p1","x":100,"y":200,"supplier_part":"C25804","supplier":"LCSC","subPart":null,
                       "pins":[{"pinNumber":"1","pinName":"1","x":0},{"pinNumber":"2","pinName":"2","x":10}]},
                "R6": {"id":"p2","x":300,"y":200,"supplier_part":"C25905","supplier":"LCSC","subPart":null,
                       "pins":[{"pinNumber":"1","pinName":"1"},{"pinNumber":"2","pinName":"2"}]}
            },
            "nets": {"VCC":["R5.1","R6.1"], "EN":["R5.2"], "GND":["R6.2"]},
            "pcbNets": {"VCC":["R5.1","R6.1"], "EN":["R5.2"], "GND":["R6.2"]},
            "placements": {"R5":{"id":"c1","x":10.5,"y":20,"rotation":0,"layer":1},
                           "R6":{"id":"c2","x":30,"y":20,"rotation":90,"layer":1}},
            "vias": {"v1":{"x":1,"y":2,"hole":0.3}},
            "wires": {}
        })
    }

    fn geometry() -> Value {
        json!({
            "traces": [{"id":"t1","net":"VCC","layer":"TOP","width":0.2,"path":[[0,0],[1,0]]},
                       {"id":"t2","net":"GND","layer":"BOTTOM","width":0.3,"path":[[0,1],[1,1]]},
                       {"id":"t3","net":"GND","layer":"TOP","width":0.3,"path":[[0,2],[1,2]]}],
            "planes": [{"id":"p","net":"GND","layer":"BOTTOM","polygon":[[0,0],[2,0],[2,2]],"voids":[]}],
            "vias": [{"id":"v1","net":"GND","x":1,"y":2,"hole":0.3,"diameter":0.6,"blind":false}],
            "incomplete": [{"kind":"unpouredCopper","layer":"TOP","net":"VCC"},
                           {"kind":"planeLayer","layer":"IN1"}]
        })
    }

    /// The snapshot as the geometry read fills it in: footprints and pads, via nets.
    fn filled(snapshot: &Value) -> Value {
        let mut out = snapshot.clone();
        let pad = |n: &str, net: &str| json!({"padNumber":n, "net":net, "layer":"TOP", "xMm":1.0, "yMm":2.0});
        out["placements"]["R5"]["footprint"] = json!("R0603");
        out["placements"]["R5"]["pads"] = json!([pad("2", "EN"), pad("1", "VCC")]);
        out["placements"]["R6"]["footprint"] = json!("R0603");
        out["placements"]["R6"]["pads"] = json!([pad("1", "VCC"), pad("2", "GND")]);
        out["vias"]["v1"]["net"] = json!("GND");
        out["vias"]["v1"]["diameter"] = json!(0.6);
        out
    }

    fn details() -> Value {
        json!({"R5": {"rotation":0, "properties": {"Value":"10k", "Supplier Part":"C25804"}},
               "R6": {"rotation":90, "properties": {"Value":"5.1k", "Supplier Part":"C25905"}}})
    }

    fn fp_with(snapshot: &Value, filled: &Value, pcb: &Value, key: &str) -> Option<String> {
        fp_full(snapshot, filled, pcb, &details(), key)
    }

    fn fp_full(
        snapshot: &Value,
        filled: &Value,
        pcb: &Value,
        details: &Value,
        key: &str,
    ) -> Option<String> {
        let board = Board {
            snapshot: filled,
            pcb,
            details: Some(details),
        };
        let reads = Reads {
            snapshot,
            board: Some(board),
            stack: None,
        };
        fingerprint(reads, &[key.to_owned()])
            .objects
            .get(key)
            .cloned()
    }

    fn fp(snapshot: &Value, key: &str) -> Option<String> {
        fp_with(snapshot, &filled(snapshot), &geometry(), key)
    }

    fn fp_geo(pcb: &Value, key: &str) -> Option<String> {
        fp_with(&board(), &filled(&board()), pcb, key)
    }

    #[test]
    fn a_part_changes_with_its_supplier_part_and_its_nets_but_not_its_place_on_the_sheet() {
        let base = board();
        let r5 = fp(&base, "part:R5").unwrap();
        let mut moved = base.clone();
        moved["parts"]["R5"]["x"] = json!(999);
        moved["parts"]["R5"]["id"] = json!("p9");
        moved["parts"]["R5"]["pins"][0]["x"] = json!(5);
        assert_eq!(
            fp(&moved, "part:R5").unwrap(),
            r5,
            "sheet position and IDs are not the design"
        );
        let mut swapped = base.clone();
        swapped["parts"]["R5"]["supplier_part"] = json!("C99999");
        assert_ne!(fp(&swapped, "part:R5").unwrap(), r5);
        let mut rewired = base.clone();
        rewired["nets"] = json!({"VCC":["R5.1","R6.1"], "RST":["R5.2"], "GND":["R6.2"]});
        assert_ne!(fp(&rewired, "part:R5").unwrap(), r5, "a pin on another net");
        assert_eq!(
            fp(&rewired, "part:R6").unwrap(),
            fp(&base, "part:R6").unwrap()
        );
        let mut pcb_only = base.clone();
        pcb_only["pcbNets"] = json!({"VCC":["R6.1"], "EN":["R5.1","R5.2"], "GND":["R6.2"]});
        assert_ne!(
            fp(&pcb_only, "part:R5").unwrap(),
            r5,
            "the PCB netlist counts too"
        );
    }

    #[test]
    fn a_part_changes_with_its_footprint_and_pads_but_not_where_the_pads_sit() {
        let base = board();
        let r5 = fp(&base, "part:R5").unwrap();
        let mut moved = filled(&base);
        moved["placements"]["R5"]["pads"][0]["xMm"] = json!(9.0);
        moved["placements"]["R5"]["pads"] = json!([
            moved["placements"]["R5"]["pads"][1],
            moved["placements"]["R5"]["pads"][0]
        ]);
        assert_eq!(fp_with(&base, &moved, &geometry(), "part:R5").unwrap(), r5);
        let mut other = filled(&base);
        other["placements"]["R5"]["footprint"] = json!("R0805");
        assert_ne!(fp_with(&base, &other, &geometry(), "part:R5").unwrap(), r5);
        let mut repadded = filled(&base);
        repadded["placements"]["R5"]["pads"][0]["net"] = json!("RST");
        assert_ne!(
            fp_with(&base, &repadded, &geometry(), "part:R5").unwrap(),
            r5
        );
        assert_eq!(
            fp_with(&base, &repadded, &geometry(), "part:R6"),
            fp(&base, "part:R6")
        );
        // A hand-typed value counts; the symbol turned on the sheet does not.
        let mut revalued = details();
        revalued["R5"]["properties"]["Value"] = json!("22k");
        revalued["R6"]["rotation"] = json!(180);
        let (fill, pcb) = (filled(&base), geometry());
        assert_ne!(
            fp_full(&base, &fill, &pcb, &revalued, "part:R5").unwrap(),
            r5
        );
        assert_eq!(
            fp_full(&base, &fill, &pcb, &revalued, "part:R6"),
            fp(&base, "part:R6")
        );
        // A part drawn as two units: what the second one is and carries counts, where it sits does not.
        let mut split = base.clone();
        split["parts"]["R5"]["units"] = json!([
            {"id":"p1","x":100,"y":200,"subPart":"A.1","pins":["1"]},
            {"id":"p9","x":500,"y":200,"subPart":"A.2","pins":["2"]}]);
        let mut both = details();
        both["R5"]["unitProperties"] = json!([both["R5"]["properties"], {"Value":"22k"}]);
        let of = |snapshot: &Value, details: &Value| {
            fp_full(snapshot, &fill, &pcb, details, "part:R5").unwrap()
        };
        let whole = of(&split, &both);
        assert_ne!(whole, r5);
        let mut dragged = split.clone();
        dragged["parts"]["R5"]["units"][1]["x"] = json!(700);
        assert_eq!(of(&dragged, &both), whole);
        let mut swapped = split.clone();
        swapped["parts"]["R5"]["units"][1]["subPart"] = json!("A.3");
        assert_ne!(of(&swapped, &both), whole);
        both["R5"]["unitProperties"][1]["Value"] = json!("10k");
        assert_ne!(of(&split, &both), whole);
        let mut missing = details();
        missing.as_object_mut().unwrap().remove("R5");
        let board = Board {
            snapshot: &fill,
            pcb: &pcb,
            details: Some(&missing),
        };
        let reads = Reads {
            snapshot: &base,
            board: Some(board),
            stack: None,
        };
        let out = fingerprint(reads, &["part:R5".to_owned()]);
        assert!(out.unknown["part:R5"].contains("properties"), "{out:?}");
    }

    #[test]
    fn nets_placements_and_vias() {
        let base = board();
        let mut more = base.clone();
        more["nets"]["EN"] = json!(["R5.2", "R6.1"]);
        assert_ne!(fp(&more, "net:EN"), fp(&base, "net:EN"));
        assert_eq!(fp(&more, "net:GND"), fp(&base, "net:GND"));
        let mut moved = base.clone();
        moved["placements"]["R5"]["x"] = json!(11.5);
        assert_ne!(fp(&moved, "placement:R5"), fp(&base, "placement:R5"));
        assert_eq!(fp(&moved, "placement:R6"), fp(&base, "placement:R6"));
        moved["placements"]["R6"]["id"] = json!("c9");
        assert_eq!(fp(&moved, "placement:R6"), fp(&base, "placement:R6"));
        let mut drilled = base.clone();
        drilled["vias"]["v1"]["hole"] = json!(0.4);
        assert_ne!(fp(&drilled, "via:v1"), fp(&base, "via:v1"));
        let mut renetted = filled(&base);
        renetted["vias"]["v1"]["net"] = json!("VCC");
        assert_ne!(
            fp_with(&base, &renetted, &geometry(), "via:v1"),
            fp(&base, "via:v1")
        );
        // Keys never collide across kinds even when the values match.
        assert_ne!(fp(&base, "part:R5"), fp(&base, "placement:R5"));
    }

    #[test]
    fn copper_by_net_ignores_ids_and_order() {
        let base = geometry();
        let mut reordered = base.clone();
        reordered["traces"] = json!([base["traces"][2], base["traces"][1], base["traces"][0]]);
        reordered["traces"][0]["id"] = json!("t9");
        assert_eq!(
            fp_geo(&reordered, "tracks:net:GND"),
            fp_geo(&base, "tracks:net:GND")
        );
        let mut wider = base.clone();
        wider["traces"][1]["width"] = json!(0.5);
        assert_ne!(
            fp_geo(&wider, "tracks:net:GND"),
            fp_geo(&base, "tracks:net:GND")
        );
        assert_eq!(
            fp_geo(&wider, "tracks:net:VCC"),
            fp_geo(&base, "tracks:net:VCC")
        );
        let mut grown = base.clone();
        grown["planes"][0]["polygon"] = json!([[0, 0], [3, 0], [3, 3]]);
        assert_ne!(
            fp_geo(&grown, "pour:GND:BOTTOM"),
            fp_geo(&base, "pour:GND:BOTTOM")
        );
        let mut shifted = base.clone();
        shifted["vias"][0]["x"] = json!(1.5);
        assert_ne!(
            fp_geo(&shifted, "vias:net:GND"),
            fp_geo(&base, "vias:net:GND")
        );
    }

    #[test]
    fn what_cannot_be_fingerprinted_is_unknown_with_a_reason() {
        let keys: Vec<String> = [
            "part:R99",
            "net:NOPE",
            "silk:R5",
            "rule:clearance",
            "stackup:board",
            "pour:VCC:TOP",
            "pour:GND:IN1",
            "tracks:VCC",
            "colour:red",
        ]
        .map(str::to_owned)
        .into();
        let (snapshot, pcb) = (board(), geometry());
        let (filled, details) = (filled(&snapshot), details());
        let reads = Reads {
            snapshot: &snapshot,
            board: Some(Board {
                snapshot: &filled,
                pcb: &pcb,
                details: Some(&details),
            }),
            stack: None,
        };
        let out = fingerprint(reads, &keys);
        assert!(out.objects.is_empty(), "{out:?}");
        assert_eq!(out.unknown.len(), keys.len());
        assert!(out.unknown["pour:VCC:TOP"].contains("not poured"));
        assert!(out.unknown["pour:GND:IN1"].contains("negative plane"));
        assert!(out.unknown["silk:R5"].contains("silkscreen"));
        assert!(out.unknown["stackup:board"].contains("not read"));
        // Without the geometry read: unknown, never a guess from half the data.
        let keys = ["tracks:net:GND", "part:R5", "via:v1"].map(str::to_owned);
        let plain = |snapshot| Reads {
            snapshot,
            board: None,
            stack: None,
        };
        let base = board();
        let out = fingerprint(plain(&base), &keys);
        for key in &keys {
            assert!(out.unknown[key].contains("geometry was not read"), "{key}");
        }
        assert!(
            fingerprint(plain(&base), &["net:GND".to_owned()])
                .objects
                .contains_key("net:GND")
        );
        for copper in [
            "pour:GND:BOTTOM",
            "tracks:net:GND",
            "vias:net:GND",
            "part:R5",
            "via:v1",
        ] {
            assert!(needs_geometry(&[copper.to_owned()]), "{copper}");
        }
        assert!(!needs_geometry(&[
            "net:R5".to_owned(),
            "placement:R5".to_owned()
        ]));
        assert!(needs_properties(&["part:R5".to_owned()]));
        assert!(!needs_properties(&["placement:R5".to_owned()]));
    }

    #[test]
    fn the_stackup_is_the_editors_report_of_it() {
        let stack = json!({"unit":"mil", "totalThickness":62.99,
            "layers":[{"name":"TOP","thickness":1.38},{"name":"Prepreg","thickness":3.91,"material":"7628"}]});
        let fp = |stack: &Value, key: &str| {
            let base = board();
            let reads = Reads {
                snapshot: &base,
                board: None,
                stack: Some(stack),
            };
            fingerprint(reads, &[key.to_owned()])
        };
        let before = fp(&stack, "stackup:board").objects["stackup:board"].clone();
        let mut thicker = stack.clone();
        thicker["layers"][1]["thickness"] = json!(4.2);
        assert_ne!(
            fp(&thicker, "stackup:board").objects["stackup:board"],
            before
        );
        assert_eq!(fp(&stack, "stackup:board").objects["stackup:board"], before);
        assert!(fp(&stack, "stackup:top").unknown["stackup:top"].contains("stackup:board"));
        assert!(needs_stackup(&["stackup:board".to_owned()]));
        assert!(!needs_stackup(&["part:R5".to_owned()]));
    }
}
