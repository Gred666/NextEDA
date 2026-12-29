//! Editor scripts grouped by what they let a caller do. A newer CLI whose static declarations
//! drifted only for the methods one group calls turns off the tools that run that group; every
//! other tool keeps working (#232).
use crate::types::AdapterOperation;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt;

pub(crate) const TARGET_JS: &str = include_str!("../templates/v1/target.js");
pub(crate) const COMMON_JS: &str = include_str!("../templates/v1/common.js");
pub(crate) const RESOLVE_JS: &str = concat!(
    include_str!("../templates/v1/library.js"),
    include_str!("../templates/v1/resolve.js")
);
pub(crate) const INSPECT_JS: &str = include_str!("../templates/v1/inspect.js");
pub(crate) const DRAW_JS: &str = include_str!("../templates/v1/draw.js");
pub(crate) const CREATE_JS: &str = include_str!("../templates/v1/create.js");
pub(crate) const CHECK_JS: &str = include_str!("../templates/v1/check.js");
pub(crate) const EDIT_JS: &str = concat!(
    include_str!("../templates/v1/library.js"),
    include_str!("../templates/v1/edit.js")
);
pub(crate) const EXPORT_JS: &str = include_str!("../templates/v1/export.js");
pub(crate) const EXPORT_3D_JS: &str = include_str!("../templates/v1/export_3d.js");
pub(crate) const GEOMETRY_JS: &str = include_str!("../templates/v1/geometry.js");
pub(crate) const RATLINES_JS: &str = include_str!("../templates/v1/ratlines.js");
pub(crate) const LAYOUT_JS: &str = include_str!("../templates/v1/layout.js");
pub(crate) const LAYOUT_EDIT_JS: &str = include_str!("../templates/v1/layout_edit.js");
pub(crate) const REVIEW_JS: &str = include_str!("../templates/v1/review.js");
pub(crate) const RENDER_JS: &str = include_str!("../templates/v1/render.js");
pub(crate) const SEARCH_JS: &str = concat!(
    include_str!("../templates/v1/library.js"),
    include_str!("../templates/v1/search.js")
);
pub(crate) const PARTS_JS: &str = concat!(
    include_str!("../templates/v1/library.js"),
    include_str!("../templates/v1/parts.js")
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Capability {
    /// `target.js` and `common.js`: every tool that opens a project runs both.
    CoreSession,
    ProjectCreate,
    /// `geometry.js`: outlines, copper, pads and holes on top of the plain board read.
    BoardGeometry,
    CheckDesign,
    SchematicWrite,
    /// `resolve.js`, `inspect.js` and `draw.js`: draw a planned schematic.
    SchematicDraw,
    /// `ratlines.js`: connections still to be routed.
    Ratlines,
    /// `layout.js` and `layout_edit.js` with the two board reads they build on: lay out a PCB.
    PcbLayout,
    ExportMfg,
    /// `export_3d.js`: BETA `PCB_ManufactureData.get3DFile` OBJ+MTL export.
    Export3d,
    RenderVisuals,
    /// `review.js`: every schematic page as files for the schematic review.
    SchematicReview,
    /// `search.js`: library parts by number, part number or keyword; opens no project.
    PartSearch,
    /// `parts.js`: library parts by LCSC number with their pins; opens no project.
    PartRead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CapabilityState {
    Available,
    /// Static declarations of methods this capability calls changed; its tools are refused.
    Degraded {
        reasons: Vec<String>,
    },
}

impl Capability {
    pub const ALL: [Self; 14] = [
        Self::CoreSession,
        Self::ProjectCreate,
        Self::BoardGeometry,
        Self::CheckDesign,
        Self::SchematicWrite,
        Self::SchematicDraw,
        Self::Ratlines,
        Self::PcbLayout,
        Self::ExportMfg,
        Self::Export3d,
        Self::RenderVisuals,
        Self::SchematicReview,
        Self::PartSearch,
        Self::PartRead,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CoreSession => "core_session",
            Self::ProjectCreate => "project_create",
            Self::BoardGeometry => "board_geometry",
            Self::CheckDesign => "check_design",
            Self::SchematicWrite => "schematic_write",
            Self::SchematicDraw => "schematic_draw",
            Self::Ratlines => "ratlines",
            Self::PcbLayout => "pcb_layout",
            Self::ExportMfg => "export_mfg",
            Self::Export3d => "export_3d",
            Self::RenderVisuals => "render_visuals",
            Self::SchematicReview => "schematic_review",
            Self::PartSearch => "part_search",
            Self::PartRead => "part_read",
        }
    }

    /// The scripts this capability executes; these are the same constants the adapter sends.
    fn sources(self) -> &'static [&'static str] {
        match self {
            Self::CoreSession => &[TARGET_JS, COMMON_JS],
            Self::ProjectCreate => &[CREATE_JS, crate::session::ENVIRONMENT],
            Self::BoardGeometry => &[GEOMETRY_JS],
            Self::CheckDesign => &[CHECK_JS],
            Self::SchematicWrite => &[EDIT_JS],
            Self::SchematicDraw => &[RESOLVE_JS, INSPECT_JS, DRAW_JS],
            Self::Ratlines => &[RATLINES_JS],
            Self::PcbLayout => &[GEOMETRY_JS, RATLINES_JS, LAYOUT_JS, LAYOUT_EDIT_JS],
            Self::ExportMfg => &[EXPORT_JS],
            Self::Export3d => &[EXPORT_3D_JS],
            Self::RenderVisuals => &[RENDER_JS],
            Self::SchematicReview => &[REVIEW_JS],
            Self::PartSearch => &[SEARCH_JS],
            Self::PartRead => &[PARTS_JS],
        }
    }

    /// `CLASS.method` keys of the editor API this capability calls directly.
    pub(crate) fn methods(self) -> BTreeSet<String> {
        self.sources()
            .iter()
            .flat_map(|s| direct_calls(s))
            .collect()
    }

    pub(crate) fn operation(self) -> AdapterOperation {
        match self {
            Self::CoreSession => AdapterOperation::Read,
            Self::ProjectCreate => AdapterOperation::Open,
            Self::BoardGeometry | Self::Ratlines => AdapterOperation::Read,
            Self::CheckDesign => AdapterOperation::Check,
            Self::SchematicWrite | Self::SchematicDraw | Self::PcbLayout => AdapterOperation::Apply,
            Self::ExportMfg | Self::Export3d | Self::SchematicReview => AdapterOperation::Export,
            Self::RenderVisuals => AdapterOperation::Render,
            Self::PartSearch | Self::PartRead => AdapterOperation::Read,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Direct `eda.<field>.<method>` references, as `CLASS.method` (`sch_Drc` → `SCH_Drc`).
/// Aliased or dynamic calls are not seen; the templates only use direct calls.
pub(crate) fn direct_calls(source: &str) -> BTreeSet<String> {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = source.as_bytes();
    let mut calls = BTreeSet::new();
    let mut from = 0;
    while let Some(found) = source[from..].find("eda.") {
        let at = from + found;
        from = at + 4;
        if at > 0 && (ident(bytes[at - 1]) || bytes[at - 1] == b'.') {
            continue;
        }
        let rest = &source[from..];
        let field_len = rest.bytes().take_while(|b| ident(*b)).count();
        let (field, after) = rest.split_at(field_len);
        let Some(after) = after.strip_prefix('.') else {
            continue;
        };
        let method = &after[..after.bytes().take_while(|b| ident(*b)).count()];
        let Some((prefix, tail)) = field.split_once('_') else {
            continue;
        };
        if !prefix.is_empty() && !tail.is_empty() && !method.is_empty() {
            calls.insert(format!("{}_{tail}.{method}", prefix.to_ascii_uppercase()));
        }
    }
    calls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_calls_map_fields_to_classes_and_skip_lookalikes() {
        let calls = direct_calls(
            "await eda.sch_Drc.check(1); jlceda.pcb_X.y(); x.eda.pcb_Y.z(); eda.sys_Timer; eda.pcb_Layer.getStackup()",
        );
        assert_eq!(
            calls,
            BTreeSet::from(["PCB_Layer.getStackup".into(), "SCH_Drc.check".into()])
        );
    }

    #[test]
    fn every_capability_calls_the_editor() {
        for cap in Capability::ALL {
            assert!(!cap.methods().is_empty(), "{cap} has no editor calls");
        }
    }
}
