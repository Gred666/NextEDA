//! What a plugin the user installs may call itself. A name that claims to be ours or official is
//! refused. Vendor-name mentions live in `nexteda-pkg` (`crates/pkg/src/vendors.rs`).

use unicode_normalization::UnicodeNormalization;

/// Text reduced to what it looks like: full-width and other compatibility forms folded, case,
/// spaces, punctuation and invisible characters dropped, look-alike letters made one.
pub fn skeleton(text: &str) -> String {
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

/// Whether `text` says it comes from us or is official.
pub(crate) fn claims_to_be_official(text: &str) -> bool {
    claims(text, &["nexteda", "官方", "official"])
}

/// Whether `text` says it comes from us, whoever else it may officially be from.
pub(crate) fn claims_to_be_nexteda(text: &str) -> bool {
    claims(text, &["nexteda"])
}

fn claims(text: &str, any_of: &[&str]) -> bool {
    let mut seen = skeleton(text);
    // Saying it is not official is the opposite claim.
    for denial in ["非官方", "unofficial"] {
        seen = seen.replace(&skeleton(denial), " ");
    }
    any_of.iter().any(|claim| seen.contains(&skeleton(claim)))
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
}
