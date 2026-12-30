//! Vendor-name mentions checked on plugin installation cards (`data/vendors.json`).

use nexteda_host::names::skeleton;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Vendor names shown as unverified when they appear: `data/vendors.json`.
static VENDORS: LazyLock<BTreeMap<String, Vec<String>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/vendors.json")).expect("data/vendors.json")
});

/// The vendors any of `texts` mentions.
pub(crate) fn mentioned_vendors(texts: &[&str]) -> Vec<&'static str> {
    let texts: Vec<String> = texts.iter().map(|t| skeleton(t)).collect();
    VENDORS
        .iter()
        .filter(|(_, aliases)| {
            aliases.iter().any(|alias| {
                let alias = skeleton(alias);
                texts.iter().any(|t| t.contains(&alias))
            })
        })
        .map(|(vendor, _)| vendor.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors_are_named_as_mentioned() {
        assert_eq!(mentioned_vendors(&["嘉立创EDA 专业版"]), ["嘉立创"]);
        assert_eq!(
            mentioned_vendors(&["ＫｉＣａｄ 检查", "JLC PCB Ltd"]),
            ["KiCad", "嘉立创"]
        );
        assert!(mentioned_vendors(&["电源检查", "liwei"]).is_empty());
    }
}
