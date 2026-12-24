//! What a schematic review reads, as files: the netlist, BOM and official check of the whole
//! schematic, and every page's drawing, pins, symbol boxes and wiring. `schreview_run` of
//! `nexteda.review-schematic` takes the folder as `exportDir`. The PCB is not read, so the board
//! may still disagree with the schematic, and neither may the schematic be free of mistakes:
//! finding those is the review's work. What cannot be matched up is listed, not refused.
use crate::actions::{action_args, script};
use crate::capability::REVIEW_JS;
use crate::process::{NORMAL, port_failure};
use crate::project::PageChoice;
use crate::types::{AdapterError, AdapterFailure, AdapterOperation};
use crate::{Adapter, Project};
use anyhow::{Context, Result, ensure};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One page of 294 parts took 3.6 s on 4.1.128.
const PAGE_BUDGET: Duration = Duration::from_secs(60);
const MAX_DRAWING_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Head {
    /// Parts without a number or unique ID; nothing else is read when there are any.
    unnumbered: usize,
    drc: Vec<Value>,
    pages: Vec<PageRef>,
    enet: String,
    bom: String,
    /// One SVG, or a ZIP of one per page when there are several.
    drawings: String,
}

#[derive(Deserialize)]
struct PageRef {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct Page {
    parts: Vec<Symbol>,
    names: Vec<Symbol>,
    links: Vec<Symbol>,
    other: Vec<Value>,
    wires: Vec<Value>,
    boxes: BTreeMap<String, Value>,
}

/// A part, a net flag or port, or a short symbol, with the ends of its pins on the page.
#[derive(Deserialize)]
struct Symbol {
    id: String,
    uid: String,
    pins: Vec<Pin>,
    #[serde(default)]
    designator: String,
    /// Which unit of a part drawn as several symbols; the units share their designator and unique ID.
    #[serde(default)]
    unit: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    net: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pin {
    number: String,
    name: String,
    pin_type: String,
    no_connect: bool,
    x: f64,
    y: f64,
}

impl Symbol {
    fn points(&self) -> Value {
        self.pins.iter().map(|p| json!([p.x, p.y])).collect()
    }
}

/// The folder written and what a caller needs to know about it.
pub(crate) struct ReviewFiles {
    pub(crate) dir: PathBuf,
    pub(crate) files: Vec<String>,
    pub(crate) pages: Value,
    pub(crate) check_findings: usize,
    /// Parts the review cannot follow from the netlist to the page or back.
    pub(crate) incomplete: Vec<String>,
}

fn decode(text: &str, what: &str) -> Result<Vec<u8>> {
    let data = base64::engine::general_purpose::STANDARD
        .decode(text)
        .with_context(|| format!("invalid base64 for {what}"))?;
    ensure!(!data.is_empty(), "empty {what}");
    Ok(data)
}

/// The `viewBox` of the root element; the review compares it before it draws on the page.
fn view_box(svg: &str) -> Option<&str> {
    let root = &svg[svg.find("<svg")?..];
    let root = &root[..root.find('>')?];
    let rest = &root[root.find("viewBox=\"")? + 9..];
    Some(&rest[..rest.find('"')?])
}

/// One SVG per page. In a ZIP the members are `SCH_<schematic>_<n>-<page>_<date>.svg`, in page order.
fn drawings(data: Vec<u8>, pages: usize) -> Result<Vec<String>> {
    let svgs = if data.starts_with(b"PK\x03\x04") {
        let mut archive = zip::ZipArchive::new(Cursor::new(data))?;
        let mut left = MAX_DRAWING_BYTES;
        (0..archive.len())
            .map(|i| {
                let entry = archive.by_index(i)?;
                let name = entry.name().to_owned();
                ensure!(
                    name.contains(&format!("_{}-", i + 1)),
                    "the drawings are not in page order: {name:?} is number {}",
                    i + 1
                );
                let mut svg = String::new();
                entry.take(left + 1).read_to_string(&mut svg)?;
                left = left
                    .checked_sub(svg.len() as u64)
                    .context("the drawings are over 64 MiB")?;
                Ok(svg)
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        vec![String::from_utf8(data)?]
    };
    ensure!(
        svgs.len() == pages,
        "{} drawings for {pages} pages",
        svgs.len()
    );
    ensure!(
        svgs.iter().all(|svg| view_box(svg).is_some()),
        "a drawing is not an SVG"
    );
    Ok(svgs)
}

/// The review joins the netlist and the pages by the parts' unique IDs.
fn unmatched(enet: &Value, pages: &[(PageRef, Page)]) -> Result<Vec<String>> {
    let listed = enet["components"]
        .as_object()
        .context("the .enet netlist lists no components")?;
    let mut drawn: BTreeMap<&str, (&str, BTreeSet<&str>)> = BTreeMap::new();
    let mut gaps = Vec::new();
    for (page, part) in symbols(pages) {
        let (name, page) = (&part.designator, &page.name);
        let (first, units) = drawn
            .entry(&part.uid)
            .or_insert_with(|| (name, BTreeSet::new()));
        if *first != name || !units.insert(&part.unit) {
            gaps.push(format!(
                "{name} on page {page} has the same unique ID {} as {first}",
                part.uid
            ));
        } else if let Some(row) = listed.get(&part.uid) {
            let known = &row["props"]["Designator"];
            if known != name.as_str() {
                gaps.push(format!("{name} on page {page} is {known} in the netlist"));
            }
        } else {
            gaps.push(format!("{name} on page {page} is not in the netlist"));
        }
    }
    for (uid, row) in listed {
        if !drawn.contains_key(uid.as_str()) {
            gaps.push(format!(
                "{} ({uid}) of the netlist is on no page",
                row["props"]["Designator"]
            ));
        }
    }
    Ok(gaps)
}

fn symbols(pages: &[(PageRef, Page)]) -> impl Iterator<Item = (&PageRef, &Symbol)> {
    pages
        .iter()
        .flat_map(|(page, drawn)| drawn.parts.iter().map(move |part| (page, part)))
}

/// `pins.json`: what the netlist does not say about a pin, its type and its no-connect mark.
fn pins(pages: &[(PageRef, Page)]) -> Value {
    let mut parts: BTreeMap<&str, (&Symbol, BTreeMap<&str, Value>)> = BTreeMap::new();
    for (_, part) in symbols(pages) {
        let (_, pins) = parts
            .entry(&part.uid)
            .or_insert_with(|| (part, BTreeMap::new()));
        for p in &part.pins {
            // A supply pin can be drawn on several units; one mark is enough.
            let marked = p.no_connect
                || pins
                    .get(p.number.as_str())
                    .is_some_and(|q| q["noConnect"] == true);
            pins.insert(
                &p.number,
                json!({"number":p.number,"name":p.name,"pinType":p.pin_type,"noConnect":marked}),
            );
        }
    }
    parts
        .into_iter()
        .map(|(uid, (part, pins))| {
            json!({"uid":uid,"designator":part.designator,"primitiveId":part.id,
                "pins":pins.into_values().collect::<Vec<_>>()})
        })
        .collect()
}

/// The smallest box around both.
fn around(a: &Value, b: &Value) -> Value {
    let edge = |key: &str, pick: fn(f64, f64) -> f64| match (a[key].as_f64(), b[key].as_f64()) {
        (Some(a), Some(b)) => json!(pick(a, b)),
        (a, b) => json!(a.or(b)),
    };
    json!({"minX":edge("minX", f64::min),"minY":edge("minY", f64::min),
        "maxX":edge("maxX", f64::max),"maxY":edge("maxY", f64::max)})
}

/// The primitives on a page that the official check names.
fn named<'a>(drc: &'a [Value], page: &'a PageRef) -> BTreeSet<&'a str> {
    drc.iter()
        .filter_map(|item| item["primitives"].as_array())
        .flatten()
        .filter(|p| p["sheet"] == page.id)
        .filter_map(|p| p["primitiveId"].as_str())
        .collect()
}

fn drawing(n: usize) -> String {
    format!("page-{}.svg", n + 1)
}

/// `geometry.json`, in the shape the review engine reads.
fn geometry(target: &Value, drc: &[Value], pages: &[(PageRef, Page)], svgs: &[String]) -> Value {
    let rows: Map<String, Value> = pages
        .iter()
        .enumerate()
        .map(|(n, (page, drawn))| {
            let key = format!("page-{}", n + 1);
            let mut components: BTreeMap<&str, Value> = BTreeMap::new();
            let mut index: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
            for part in &drawn.parts {
                let bbox = drawn.boxes.get(&part.id).unwrap_or(&Value::Null);
                components
                    .entry(&part.uid)
                    .and_modify(|unit| unit["bbox"] = around(&unit["bbox"], bbox))
                    .or_insert_with(
                        || json!({"designator":part.designator,"primitiveId":part.id,"bbox":bbox}),
                    );
                index.entry(&part.designator).or_default().insert(&part.uid);
            }
            let named: BTreeMap<&str, Value> = named(drc, page)
                .into_iter()
                .filter_map(|id| Some((id, json!({"bbox":drawn.boxes.get(id)?}))))
                .collect();
            let row = json!({
                "pageUuid":page.id, "pageName":page.name, "pageFileKey":key,
                "schematicUuid":target["schematic"], "schematicName":target["schematicName"],
                "pageWidth":null, "pageHeight":null,
                "svgViewBox":view_box(&svgs[n]), "svgPath":drawing(n), "pngPath":null,
                "components":components, "designatorIndex":index, "drcPrimitives":named,
            });
            (key, row)
        })
        .collect();
    json!({"currentPage":null,"currentSchematic":target["schematicName"],"pages":rows})
}

/// `wiring.json`: which wire carries which name and touches which pin. The editor keeps wires that
/// meet as one primitive, so `wires` are the connected pieces of the drawing.
fn wiring(pages: &[(PageRef, Page)]) -> Value {
    let rows: Value = pages
        .iter()
        .map(|(page, drawn)| {
            let names: Value = drawn
                .names
                .iter()
                .map(|s| json!({"id":s.id,"kind":s.kind,"net":s.net,"points":s.points()}))
                .collect();
            let links: Value = drawn
                .links
                .iter()
                .map(|s| json!({"id":s.id,"points":s.points()}))
                .collect();
            let pins: Value = drawn
                .parts
                .iter()
                .flat_map(|s| {
                    s.pins.iter().map(move |p| {
                        json!({"uid":s.uid,"designator":s.designator,"number":p.number,"point":[p.x,p.y]})
                    })
                })
                .collect();
            json!({"name":page.name,"wires":drawn.wires,"names":names,"links":links,
                "pins":pins,"other":drawn.other})
        })
        .collect();
    json!({"schemaVersion":1,"pages":rows})
}

impl Adapter {
    pub(crate) fn export_for_review(
        &mut self,
        project: &Project,
        parent: &Path,
    ) -> Result<ReviewFiles> {
        self.run_review_export(project, parent).map_err(|e| {
            if e.is::<AdapterError>() {
                return e;
            }
            let cause = port_failure(AdapterOperation::Export, &e, "schematic export failed");
            e.context(AdapterError::Failed(cause))
        })
    }

    fn run_review_export(&mut self, project: &Project, parent: &Path) -> Result<ReviewFiles> {
        let parent = project.prepare_output_dir(parent)?;
        let code = script(REVIEW_JS);
        let args = action_args(&project.target, &[])?;
        let (head, pages) = self.on_project(
            project,
            Some(project.board()),
            PageChoice::First,
            |cli, id, _| {
                let head: Head = serde_json::from_value(cli.invoke(
                    id,
                    "review",
                    &code,
                    args.clone(),
                    NORMAL,
                )?)?;
                let mut pages = Vec::new();
                for page in &head.pages {
                    let mut args = args.clone();
                    args["read"] = json!({"page":page.id,"ids":named(&head.drc, page)});
                    pages.push(serde_json::from_value::<Page>(cli.invoke(
                        id,
                        "reviewPage",
                        &code,
                        args,
                        PAGE_BUDGET,
                    )?)?);
                }
                Ok((head, pages))
            },
        )?;
        project.check(self, true)?;
        if head.unnumbered > 0 {
            return Err(AdapterError::Unsupported(AdapterFailure {
                operation: AdapterOperation::Export,
                project: None,
                message: format!(
                    "{} parts have no number (such as \"R?\") or no unique ID yet; the editor would number them and save the project while it writes the netlist. Number the parts in JLCEDA and save, then export again",
                    head.unnumbered
                ),
            })
            .into());
        }
        let pages: Vec<(PageRef, Page)> = head.pages.into_iter().zip(pages).collect();

        let netlist = decode(&head.enet, "the netlist")?;
        let enet = serde_json::from_slice(&netlist).context("the .enet netlist is not JSON")?;
        let svgs = drawings(decode(&head.drawings, "the drawings")?, pages.len())?;
        let incomplete = unmatched(&enet, &pages)?;

        let dir = tempfile::Builder::new()
            .prefix("nexteda-review-")
            .tempdir_in(parent)?;
        let mut files = Vec::new();
        let mut write = |name: String, data: &[u8]| -> Result<()> {
            fs::write(dir.path().join(&name), data)?;
            files.push(name);
            Ok(())
        };
        write("board.enet".into(), &netlist)?;
        write("bom.csv".into(), &decode(&head.bom, "the BOM")?)?;
        for (name, value) in [
            ("drc.json", &json!(head.drc)),
            ("pins.json", &pins(&pages)),
            ("wiring.json", &wiring(&pages)),
            (
                "geometry.json",
                &geometry(&project.target, &head.drc, &pages, &svgs),
            ),
        ] {
            write(name.into(), &serde_json::to_vec(value)?)?;
        }
        for (n, svg) in svgs.iter().enumerate() {
            write(drawing(n), svg.as_bytes())?;
        }
        self.record(
            json!({"event":"exportForReview","path":dir.path(),"manifest":project.manifest}),
        )?;
        Ok(ReviewFiles {
            files,
            pages: pages
                .iter()
                .enumerate()
                .map(|(n, (page, drawn))| {
                    let parts: BTreeSet<&str> =
                        drawn.parts.iter().map(|p| p.uid.as_str()).collect();
                    json!({"name":page.name,"parts":parts.len(),"drawing":drawing(n)})
                })
                .collect(),
            check_findings: head.drc.len(),
            incomplete,
            dir: dir.keep(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zipped(names: &[&str]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (n, name) in names.iter().enumerate() {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            write!(zip, "<svg viewBox=\"0 {n} 9 9\"/>").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn drawings_are_matched_to_pages_by_their_number() {
        let one = drawings(b"<svg viewBox=\"0 0 9 9\"/>".to_vec(), 1).unwrap();
        assert_eq!(view_box(&one[0]), Some("0 0 9 9"));
        let names = ["SCH_S_1-Power_2026-12-23.svg", "SCH_S_2-USB_2026-12-23.svg"];
        let two = drawings(zipped(&names), 2).unwrap();
        assert_eq!(view_box(&two[1]), Some("0 1 9 9"));

        for (data, pages, message) in [
            (zipped(&[names[1], names[0]]), 2, "not in page order"),
            (zipped(&names), 3, "2 drawings for 3 pages"),
            (b"%PDF-1.4".to_vec(), 1, "not an SVG"),
            // A viewBox further in is not the page's.
            (
                b"<svg><g viewBox=\"0 0 1 1\"/></svg>".to_vec(),
                1,
                "not an SVG",
            ),
        ] {
            let error = drawings(data, pages).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn oversized_drawings_are_refused() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("SCH_S_1-P1_x.svg", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&vec![b' '; MAX_DRAWING_BYTES as usize + 1])
            .unwrap();
        let error = drawings(zip.finish().unwrap().into_inner(), 1).unwrap_err();
        assert!(error.to_string().contains("over 64 MiB"), "{error}");
    }

    fn symbol(uid: &str, designator: &str, unit: &str, pins: Value) -> Value {
        json!({"id":format!("{uid}{unit}"),"uid":uid,"designator":designator,"unit":unit,"pins":pins})
    }

    fn page(id: &str, parts: Value, boxes: Value) -> (PageRef, Page) {
        let page = json!({"parts":parts,"names":[],"links":[],"other":[],"wires":[],"boxes":boxes});
        let known = PageRef {
            id: id.into(),
            name: id.to_uppercase(),
        };
        (known, serde_json::from_value(page).unwrap())
    }

    fn pin(number: &str, no_connect: bool) -> Value {
        json!({"number":number,"name":"","pinType":"IN","noConnect":no_connect,"x":0,"y":0})
    }

    fn netlist(parts: &[(&str, &str)]) -> Value {
        let rows: Map<String, Value> = parts
            .iter()
            .map(|(uid, name)| ((*uid).into(), json!({"props":{"Designator":name}})))
            .collect();
        json!({ "components": rows })
    }

    #[test]
    fn units_of_one_part_are_one_part() {
        // An LM358 on 4.1.128: two symbols with the same designator and unique ID.
        let pages = [page(
            "p1",
            json!([
                symbol("g1", "U4", "A.1", json!([pin("8", true), pin("1", false)])),
                symbol("g1", "U4", "A.2", json!([pin("8", false), pin("7", true)]))
            ]),
            json!({"g1A.1":{"minX":0,"minY":5,"maxX":10,"maxY":15},"g1A.2":{"minX":-5,"minY":8,"maxX":5,"maxY":20}}),
        )];
        assert!(
            unmatched(&netlist(&[("g1", "U4")]), &pages)
                .unwrap()
                .is_empty()
        );
        let pins = pins(&pages);
        assert_eq!(pins.as_array().unwrap().len(), 1);
        let marks: Vec<(&str, bool)> = pins[0]["pins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["number"].as_str().unwrap(), p["noConnect"] == true))
            .collect();
        assert_eq!(marks, [("1", false), ("7", true), ("8", true)]);
        let drawn = geometry(
            &json!({}),
            &[],
            &pages,
            &["<svg viewBox=\"0 0 1 1\">".into()],
        );
        assert_eq!(
            drawn["pages"]["page-1"]["components"]["g1"]["bbox"],
            json!({"minX":-5.0,"minY":5.0,"maxX":10.0,"maxY":20.0})
        );
        assert_eq!(
            drawn["pages"]["page-1"]["designatorIndex"],
            json!({"U4":["g1"]})
        );
    }

    #[test]
    fn parts_the_review_cannot_follow_are_listed() {
        let pages = [
            page(
                "p1",
                json!([
                    symbol("g1", "R1", "R", json!([])),
                    symbol("g2", "R2", "R", json!([]))
                ]),
                json!({}),
            ),
            page(
                "p2",
                // A copy of R1 that kept its ID, another part with the ID of R2, a renamed part, a
                // part the netlist lacks.
                json!([
                    symbol("g1", "R1", "R", json!([])),
                    symbol("g2", "C1", "C", json!([])),
                    symbol("g3", "R3", "R", json!([])),
                    symbol("g4", "R4", "R", json!([]))
                ]),
                json!({}),
            ),
        ];
        let netlist = netlist(&[("g1", "R1"), ("g2", "R2"), ("g3", "R9"), ("g5", "R5")]);
        assert_eq!(
            unmatched(&netlist, &pages).unwrap(),
            [
                "R1 on page P2 has the same unique ID g1 as R1",
                "C1 on page P2 has the same unique ID g2 as R2",
                "R3 on page P2 is \"R9\" in the netlist",
                "R4 on page P2 is not in the netlist",
                "\"R5\" (g5) of the netlist is on no page",
            ]
        );
        assert!(unmatched(&json!([]), &pages).is_err());
    }

    #[test]
    fn what_the_check_names_keeps_its_place_on_its_page() {
        let parts = json!([symbol("g1", "R1", "", json!([]))]);
        let boxes = json!({"g1":{"minX":1},"w1":{"minX":2},"w2":{"minX":3}});
        let pages = [page("p1", parts, boxes)];
        let drc = [
            json!({"primitives":[{"primitiveId":"g1","sheet":"p1"},{"primitiveId":"w1","sheet":"p1"},
                {"primitiveId":"w2","sheet":"p2"},{"primitiveId":"gone","sheet":"p1"}]}),
            json!({"primitives":null}),
        ];
        let drawn = geometry(
            &json!({}),
            &drc,
            &pages,
            &["<svg viewBox=\"0 0 1 1\">".into()],
        );
        assert_eq!(
            drawn["pages"]["page-1"]["drcPrimitives"],
            json!({"g1":{"bbox":{"minX":1}},"w1":{"bbox":{"minX":2}}})
        );
    }
}
