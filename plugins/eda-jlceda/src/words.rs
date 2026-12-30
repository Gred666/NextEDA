//! What an edit did, in the words of the confirmation on which the user decides whether the project
//! takes it.
use crate::RenderArtifacts;
use crate::diff::{EntityDelta, NetDelta, SemanticBoardDiff};
use crate::layout::{Board, LayoutEdit};
use anyhow::Result;
use nexteda_plugin_sdk::changes::Changes;
use serde_json::Value;

/// Names or items listed one by one; the rest is counted.
const MAX_LISTED: usize = 12;

/// The pictures before and after an edit, for a card: only the drawings, as a PDF cannot be shown.
pub(crate) fn pictures(
    changes: &mut Changes,
    before: Option<&RenderArtifacts>,
    after: Option<&RenderArtifacts>,
) {
    let picture = |of: Option<&RenderArtifacts>| {
        let of = of?;
        of.schematic_svg.clone().or(of.schematic_png.clone())
    };
    (changes.before, changes.after) = (picture(before), picture(after));
}

/// An edit of the schematic: `open` is what `open_ends` found after it.
pub(crate) fn of_drawing(
    diff: &SemanticBoardDiff,
    warnings: Vec<String>,
    open: Option<&Value>,
) -> Changes {
    let mut lines = entities("器件", &diff.parts_added, &diff.parts_removed);
    lines.extend(modified("器件", &diff.parts_modified));
    lines.extend(nets(
        "原理图网络",
        &diff.schematic_nets_added,
        &diff.schematic_nets_removed,
        &diff.schematic_nets_modified,
    ));
    let placements = (&diff.placements_added, &diff.placements_removed);
    lines.extend(entities(" PCB 上的器件", placements.0, placements.1));
    lines.extend(modified(" PCB 上的器件", &diff.placements_modified));
    lines.extend(pcb_nets(diff));
    lines.extend(entities("过孔", &diff.vias_added, &diff.vias_removed));
    lines.extend(modified("过孔", &diff.vias_modified));
    Changes {
        lines,
        notes: warnings,
        now: open.map(still_open).unwrap_or_default(),
        ..Changes::default()
    }
}

fn still_open(open: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(alone) = open["singlePinNets"].as_object().filter(|n| !n.is_empty()) {
        let alone = alone.iter().map(|(net, pins)| {
            let pins = pins.as_array().into_iter().flatten();
            format!("{net}（{}）", listed(pins.filter_map(Value::as_str)))
        });
        lines.push(format!("只有一个引脚的网络：{}", listed(alone)));
    }
    let pins = open["unconnectedPins"].as_array().into_iter().flatten();
    let pins: Vec<_> = pins.filter_map(Value::as_str).collect();
    if !pins.is_empty() {
        lines.push(format!("没接的引脚：{}", listed(pins)));
    }
    if let Some(error) = open["error"].as_str() {
        lines.push(format!("没能查出哪些引脚还没接：{error}"));
    }
    lines
}

/// An edit of the PCB. It was read back as asked for, so what was asked for is what it did.
pub(crate) fn of_layout(
    edit: &LayoutEdit,
    diff: &SemanticBoardDiff,
    before: &Board,
    after: &Board,
    new_violations: usize,
) -> Result<Changes> {
    let mut lines = Vec::new();
    if edit.update_from_schematic {
        lines.push("把原理图里的新器件和网络更新到 PCB".to_owned());
    }
    if let Some(count) = edit.layer_count {
        lines.push(format!("铜层改为 {count} 层"));
    }
    if let Some(outline) = &edit.outline {
        lines.push(match outline.rect {
            Some([_, _, w, h]) => format!("板框改为 {} × {} mm", mm(w), mm(h)),
            None => "换了板框形状".to_owned(),
        });
    }
    let on_board = " PCB 上的器件";
    lines.extend(entities(
        on_board,
        &diff.placements_added,
        &diff.placements_removed,
    ));
    if !diff.placements_modified.is_empty() {
        let moved = diff.placements_modified.iter().map(|part| &part.id);
        lines.push(format!("移动了器件：{}", listed(moved)));
    }
    if !edit.remove.nets.is_empty() {
        let nets = listed(&edit.remove.nets);
        lines.push(format!("删掉这些网络的走线和过孔：{nets}"));
    }
    if !edit.remove.ids.is_empty() {
        let count = edit.remove.ids.len();
        lines.push(format!("删掉 {count} 处走线、过孔、铺铜或禁布区"));
    }
    for class in edit.net_classes.iter().take(MAX_LISTED) {
        let rules = [
            ("线宽", class.track_width),
            ("最细", class.min_track_width),
            ("间距", class.clearance),
        ];
        let rules = rules.map(|(name, mil)| mil.map(|mil| format!("{name} {mil} mil")));
        let rules: Vec<_> = rules.into_iter().flatten().collect();
        let rules = match rules.is_empty() {
            true => "归为一类".to_owned(),
            false => rules.join("，"),
        };
        lines.push(format!("网络 {} 的规则：{rules}", listed(&class.nets)));
    }
    // A confirmation says of everything that it is there, if not what.
    if let Some(rest) = edit.net_classes.get(MAX_LISTED..).filter(|r| !r.is_empty()) {
        let names = listed(rest.iter().map(|class| &class.name));
        lines.push(format!("另外还设了 {} 类网络规则：{names}", rest.len()));
    }
    let on = |nets: Vec<&String>| {
        let mut nets = nets;
        let mut seen = std::collections::BTreeSet::new();
        nets.retain(|net| seen.insert(*net));
        listed(nets)
    };
    if !edit.tracks.is_empty() {
        let nets = on(edit.tracks.iter().map(|track| &track.net).collect());
        lines.push(format!("画了 {} 条走线：{nets}", edit.tracks.len()));
    }
    if !edit.vias.is_empty() {
        let nets = on(edit.vias.iter().map(|via| &via.net).collect());
        lines.push(format!("打了 {} 个过孔：{nets}", edit.vias.len()));
    }
    if !edit.pours.is_empty() {
        let pours = edit.pours.iter();
        let pours = pours.map(|pour| format!("{}（{}）", pour.net, layer(&pour.layer)));
        lines.push(format!("铺铜：{}", listed(pours)));
    }
    if !edit.keepouts.is_empty() {
        lines.push(format!("加了 {} 个禁布区", edit.keepouts.len()));
    }
    lines.extend(pcb_nets(diff));

    let mut notes = Vec::new();
    let (was, is) = (before.counts(), after.counts());
    let counted = [
        ("layers", "铜层", "层"),
        ("tracks", "走线", "段"),
        ("vias", "过孔", "个"),
        ("pours", "铺铜", "块"),
        ("keepouts", "禁布区", "个"),
    ];
    let counted = counted.iter().filter(|(key, ..)| was[key] != is[key]);
    let counted: Vec<_> = counted
        .map(|(key, name, unit)| format!("{name} {} → {} {unit}", was[key], is[key]))
        .collect();
    if !counted.is_empty() {
        notes.push(format!("改完读回：{}", counted.join("，")));
    }
    if new_violations > 0 {
        notes.push(format!("规则检查新出现 {new_violations} 处问题"));
    }
    let mut now = vec![
        format!("规则检查的问题：{} 处", after.violations()),
        match after.unrouted()["connections"].as_u64() {
            Some(0) => "连线都接上了".to_owned(),
            count => format!("还有 {} 处连线没接上", count.unwrap_or_default()),
        },
    ];
    let empty = after.empty_pours()?.into_iter();
    now.extend(empty.map(|(net, on)| format!("铺铜是空的：{net}（{}）", layer(&on))));
    Ok(Changes {
        lines,
        notes,
        now,
        ..Changes::default()
    })
}

fn listed<T: AsRef<str>>(names: impl IntoIterator<Item = T>) -> String {
    let names: Vec<T> = names.into_iter().collect();
    let shown: Vec<_> = names.iter().take(MAX_LISTED).map(T::as_ref).collect();
    let shown = shown.join("、");
    match names.len() > MAX_LISTED {
        true => format!("{shown} 等共 {} 个", names.len()),
        false => shown,
    }
}

fn entities(kind: &str, added: &[String], removed: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    for (did, names) in [("新增", added), ("删除", removed)] {
        if !names.is_empty() {
            lines.push(format!("{did}{kind}：{}", listed(names)));
        }
    }
    lines
}

fn modified(kind: &str, all: &[EntityDelta]) -> Vec<String> {
    let mut lines: Vec<_> = (all.iter().take(MAX_LISTED))
        .map(|one| {
            let changes = one.changes.iter().map(|change| {
                let (before, after) = (shown(&change.before), shown(&change.after));
                format!("{} {before} → {after}", field(&change.field))
            });
            let changes: Vec<_> = changes.collect();
            format!("改了{kind} {}：{}", one.id, changes.join("；"))
        })
        .collect();
    lines.extend(rest(kind, all.len()));
    lines
}

fn nets(kind: &str, added: &[String], removed: &[String], all: &[NetDelta]) -> Vec<String> {
    let mut lines = entities(kind, added, removed);
    lines.extend(all.iter().take(MAX_LISTED).map(|net| {
        let pins = [("接上", &net.added_pins), ("断开", &net.removed_pins)];
        let pins = pins.iter().filter(|(_, pins)| !pins.is_empty());
        let pins: Vec<_> = pins
            .map(|(did, pins)| format!("{did} {}", listed(*pins)))
            .collect();
        format!("{} {}：{}", kind.trim_start(), net.net, pins.join("，"))
    }));
    lines.extend(rest(kind, all.len()));
    lines
}

fn pcb_nets(diff: &SemanticBoardDiff) -> Vec<String> {
    nets(
        " PCB 网络",
        &diff.pcb_nets_added,
        &diff.pcb_nets_removed,
        &diff.pcb_nets_modified,
    )
}

fn rest(kind: &str, all: usize) -> Option<String> {
    let more = all.checked_sub(MAX_LISTED).filter(|more| *more > 0)?;
    Some(format!("另有 {more} 个{kind}有改动，没有逐个列出"))
}

/// A field of a unit is `LM358.2 x`; see `unit_changes`.
fn field(name: &str) -> String {
    let (unit, name) = name.rsplit_once(' ').unwrap_or(("", name));
    let name = match name {
        "supplier_part" => "料号",
        "supplier" => "供应商",
        "subPart" => "子件",
        "layer" => "层",
        "rotation" => "旋转角",
        "hole" => "孔径",
        "$value" => "内容",
        other => other,
    };
    format!("{unit} {name}").trim_start().to_owned()
}

fn shown(value: &Value) -> String {
    match value {
        Value::Null => "无".to_owned(),
        Value::String(text) if text.is_empty() => "空".to_owned(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn layer(name: &str) -> String {
    match name {
        "TOP" => "顶层".to_owned(),
        "BOTTOM" => "底层".to_owned(),
        "MULTI" => "所有铜层".to_owned(),
        _ => match name.strip_prefix("IN") {
            Some(number) => format!("内层 {number}"),
            None => name.to_owned(),
        },
    }
}

fn mm(mil: f64) -> f64 {
    (mil * 0.254).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_semantic_diff;
    use serde_json::json;

    #[test]
    fn a_drawing_is_told_part_by_part_and_what_is_left_out_is_counted() {
        let resistors = |x: i32| {
            let all = (0..14).map(|i| (format!("R{i:02}"), json!({ "x": x })));
            Value::Object(all.collect())
        };
        let mut before = json!({ "parts": resistors(0), "nets": { "SDA": ["U1.2", "R00.1"] },
            "vias": { "V1": { "hole": 12 }, "V2": { "hole": 12 } },
            "placements": { "U2": { "layer": 1 } } });
        before["parts"]["U1"] = json!({ "supplier_part": "C1", "supplier": "" });
        let mut after = json!({ "parts": resistors(5), "nets": { "SDA": ["U1.2", "R01.1"], "SCL": [] },
            "pcbNets": { "GND": ["U1.1"] }, "vias": { "V2": { "hole": 10 } },
            "placements": { "U1": {}, "U2": { "layer": 2 } } });
        after["parts"]["U1"] = json!({ "supplier_part": "C2" });
        let open =
            json!({ "singlePinNets": { "SCL": ["U1.3"] }, "unconnectedPins": ["U1.4 (NC)"] });
        let diff = compute_semantic_diff(&before, &after);
        let told = of_drawing(&diff, vec!["小心".to_owned()], Some(&open));
        assert_eq!(told.lines.len(), 12 + 1 + 7, "{:#?}", told.lines);
        for line in [
            "改了器件 R00：x 0 → 5",
            "另有 3 个器件有改动，没有逐个列出",
            "新增原理图网络：SCL",
            "原理图网络 SDA：接上 R01.1，断开 R00.1",
            "新增 PCB 上的器件：U1",
            "新增 PCB 网络：GND",
            "删除过孔：V1",
            "改了 PCB 上的器件 U2：层 1 → 2",
            "改了过孔 V2：孔径 12 → 10",
        ] {
            assert!(
                told.lines.iter().any(|l| l == line),
                "{line}: {:#?}",
                told.lines
            );
        }
        assert_eq!(told.notes, ["小心"]);
        assert_eq!(
            told.now,
            ["只有一个引脚的网络：SCL（U1.3）", "没接的引脚：U1.4 (NC)"]
        );

        let swap = compute_semantic_diff(
            &json!({ "parts": { "U1": before["parts"]["U1"] } }),
            &json!({ "parts": { "U1": after["parts"]["U1"] } }),
        );
        let told = of_drawing(&swap, Vec::new(), Some(&json!({ "error": "x" })));
        assert_eq!(told.now, ["没能查出哪些引脚还没接：x"]);
        assert_eq!(told.lines, ["改了器件 U1：料号 C1 → C2；供应商 空 → 无"]);
        assert_eq!(field("LM358.2 supplier_part"), "LM358.2 料号");
        assert_eq!(
            listed(["a"; 13]),
            format!("{} 等共 13 个", ["a"; 12].join("、"))
        );
    }
}
