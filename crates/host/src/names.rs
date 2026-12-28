//! What a plugin the user installs may call itself. A name that claims to be ours or official is
//! refused; a name that mentions a vendor is allowed, and the card says nobody checked it.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Vendor names shown as unverified when they appear: `data/vendors.json`.
static VENDORS: LazyLock<BTreeMap<String, Vec<String>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/vendors.json")).expect("data/vendors.json")
});

/// Text reduced to what it looks like: full-width and other compatibility forms folded, case,
/// spaces, punctuation and invisible characters dropped, look-alike letters made one.
fn skeleton(text: &str) -> String {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric() || *c == '!' || *c == '|')
        .map(|c| match c {
            // Cyrillic and Greek letters that look like Latin ones, and digits used as letters.
            'а' | 'α' | 'ɑ' => 'a',
            'ԁ' => 'd',
            'е' | 'ё' | 'ε' | '3' => 'e',
            'і' | 'ι' | 'ı' | 'ӏ' | 'i' | '1' | '!' | '|' => 'l',
            'ո' => 'n',
            'ν' => 'n',
            'о' | 'ο' | '0' => 'o',
            'р' | 'ρ' => 'p',
            'с' | 'ϲ' => 'c',
            'т' | 'τ' => 't',
            'х' | 'χ' => 'x',
            'һ' => 'h',
            other => other,
        })
        .collect()
}

/// Whether `text` says it comes from NextEDA itself (used to ensure non-NextEDA vendors cannot
/// impersonate NextEDA even when they hold a VerifiedVendor endorsement).
pub(crate) fn claims_to_be_nexteda(text: &str) -> bool {
    let mut seen = skeleton(text);
    for denial in ["非官方", "unofficial"] {
        seen = seen.replace(&skeleton(denial), " ");
    }
    seen.contains(&skeleton("nexteda"))
}

/// Whether `text` says it comes from us or is official.
pub(crate) fn claims_to_be_official(text: &str) -> bool {
    let mut seen = skeleton(text);
    // Saying it is not official is the opposite claim.
    for denial in ["非官方", "unofficial"] {
        seen = seen.replace(&skeleton(denial), " ");
    }
    ["nexteda", "官方", "official"]
        .iter()
        .any(|claim| seen.contains(&skeleton(claim)))
}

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
    fn claims_are_caught_however_they_are_written() {
        for name in [
            "NextEDA 电源检查",
            "nexteda",
            "ＮｅｘｔＥＤＡ 助手",
            "N e x t - E D A",
            "Next\u{200B}EDA",
            "Nехtеdа",
            "N3XT3DA",
            "官方嘉立创插件",
            "官 方 插件",
            "官\u{2060}方",
            "Official KiCad",
            "0fficiaI tools",
            "оffiсiаl",
            "KiCad OFF1C1AL",
        ] {
            assert!(claims_to_be_official(name), "{name:?}");
        }
    }

    #[test]
    fn ordinary_community_names_are_not_caught() {
        for name in [
            "嘉立创下单助手",
            "非官方嘉立创助手",
            "Unofficial KiCad helper",
            "Next step EDA",
            "电源检查",
            "official-free 不算",
            "Office tools",
            "EDA 下一步",
        ] {
            let expected = name == "official-free 不算";
            assert_eq!(claims_to_be_official(name), expected, "{name:?}");
        }
    }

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
