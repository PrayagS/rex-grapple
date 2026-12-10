use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Hyperlink {
    pub label: String,
    pub target: String,
}

/// Extracts labeled OSC 8 spans from Rex's VT serialization, newest first.
pub fn extract_hyperlinks(vt: &str) -> Vec<Hyperlink> {
    static MARKER: OnceLock<Regex> = OnceLock::new();
    static ESCAPE: OnceLock<Regex> = OnceLock::new();
    let marker = MARKER.get_or_init(|| {
        Regex::new(r"\x1b\]8;[^;\x07\x1b]*;([^\x07\x1b]*)(?:\x07|\x1b\\)").unwrap()
    });
    let escape = ESCAPE.get_or_init(|| {
        Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[ -/]*[@-Z\\-_])")
            .unwrap()
    });
    let mut links = Vec::new();
    let mut active = None;
    let mut finish = |target: &str, span: &str| {
        if target.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return;
        }
        let clean = escape.replace_all(span, "");
        let label = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        if !label.is_empty() {
            links.push(Hyperlink {
                label,
                target: target.into(),
            });
        }
    };
    for fields in marker.captures_iter(vt) {
        let mark = fields.get(0).unwrap();
        if let Some((target, start)) = active.take() {
            finish(target, &vt[start..mark.start()]);
        }
        let target = fields.get(1).unwrap().as_str();
        if !target.is_empty() {
            active = Some((target, mark.end()));
        }
    }
    if let Some((target, start)) = active {
        finish(target, &vt[start..]);
    }
    links.reverse();
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bel_and_st_links_with_same_labels_and_different_targets() {
        let vt = concat!(
            "not linked ",
            "\x1b]8;id=first;https://example.org/a\x07\x1b[31mdocs\x1b[0m\x1b]8;;\x07",
            " plain text ",
            "\x1b]8;;https://example.org/b\x1b\\docs\x1b]8;;\x1b\\",
        );
        let links = extract_hyperlinks(vt);
        assert_eq!(
            links
                .iter()
                .map(|link| (link.label.as_str(), link.target.as_str()))
                .collect::<Vec<_>>(),
            [
                ("docs", "https://example.org/b"),
                ("docs", "https://example.org/a"),
            ]
        );
    }

    #[test]
    fn ignores_empty_spans_and_control_characters_in_targets() {
        let vt = "\x1b]8;;https://example.org/empty\x07\x1b]8;;\x07\x1b]8;;https://example.org/\rtarget\x07bad\x1b]8;;\x07";
        assert!(extract_hyperlinks(vt).is_empty());
    }
}
