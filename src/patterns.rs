use crate::screen::ScreenGrid;
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TokenKind {
    Url,
    Path,
    GitSha,
    Uuid,
    Ip,
    Docker,
    K8s,
    Quote,
    SQuote,
    Word,
    Line,
}

impl TokenKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::Path => "path",
            Self::GitSha => "sha",
            Self::Uuid => "uuid",
            Self::Ip => "ip",
            Self::Docker => "img",
            Self::K8s => "k8s",
            Self::Quote => "quote",
            Self::SQuote => "s-quote",
            Self::Word => "word",
            Self::Line => "line",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilterKind {
    All,
    Url,
    Osc8,
    Path,
    Word,
    Quote,
    SQuote,
    Line,
}

impl FilterKind {
    pub const ORDER: [FilterKind; 8] = [
        FilterKind::Word,
        FilterKind::Line,
        FilterKind::Url,
        FilterKind::Osc8,
        FilterKind::Path,
        FilterKind::Quote,
        FilterKind::SQuote,
        FilterKind::All,
    ];

    pub fn from_str_loose(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "url" | "urls" => Self::Url,
            "osc8" => Self::Osc8,
            "path" | "paths" => Self::Path,
            "word" | "words" => Self::Word,
            "quote" | "quotes" => Self::Quote,
            "s-quote" | "squote" | "single-quote" => Self::SQuote,
            "line" | "lines" => Self::Line,
            _ => Self::All,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Url => "url",
            Self::Osc8 => "osc8",
            Self::Path => "path",
            Self::Word => "word",
            Self::Quote => "quote",
            Self::SQuote => "s-quote",
            Self::Line => "line",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ORDER.iter().position(|&x| x == self).unwrap_or(0);
        Self::ORDER[(idx + 1) % Self::ORDER.len()]
    }
}

/// A matched token positioned on the visible `ScreenGrid`.
#[derive(Debug, Clone)]
pub struct HintMatch {
    pub kind: TokenKind,
    pub text: String,
    pub row: u16,
    pub col: u16,
    /// Visual `(row, start_col, cell_len)` segments (supports wrapped matches).
    pub spans: Vec<(u16, u16, u16)>,
}

/// An extracted item for `fzf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractItem {
    pub text: String,
    pub kind: TokenKind,
    pub is_alt: bool,
}

struct CompiledPatterns {
    url: Regex,
    url_host: Regex,
    uuid: Regex,
    docker: Regex,
    k8s: Regex,
    path: Regex,
    ip: Regex,
    git_sha: Regex,
    quote: Regex,
    squote: Regex,
    word: Regex,
    exclude_path: Regex,
}

fn patterns() -> &'static CompiledPatterns {
    static PATS: OnceLock<CompiledPatterns> = OnceLock::new();
    PATS.get_or_init(|| CompiledPatterns {
        url: Regex::new(
            r#"(?:https?://|git@|git://|ssh://|s?ftp://|file:///)[^\s"'<>()\[\]{}|`]+"#,
        )
        .unwrap(),
        url_host: Regex::new(r#"://([^/:?\s]+)"#).unwrap(),
        uuid: Regex::new(
            r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
        )
        .unwrap(),
        docker: Regex::new(
            r"\b(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}(?::\d+)?/[a-z0-9._/-]+(?::[a-zA-Z0-9._-]+|@sha256:[0-9a-f]{64})\b",
        )
        .unwrap(),
        k8s: Regex::new(
            r"\b(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)-(?:[0-9a-f]{7,10}|[a-z0-9]{5})-[a-z0-9]{5}\b",
        )
        .unwrap(),
        path: Regex::new(
            r#"(?:(?:~|\.{1,2})/(?:[A-Za-z0-9_.+-]+/)*|/?(?:[A-Za-z0-9_.+-]+/)+)[A-Za-z0-9_.+-]+(?::\d+(?::\d+)?)?"#,
        )
        .unwrap(),
        ip: Regex::new(
            r"\b(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?::\d{1,5})?\b",
        )
        .unwrap(),
        git_sha: Regex::new(r"\b[0-9a-f]{7,40}\b").unwrap(),
        quote: Regex::new(r#""([^"\r\n]{2,})""#).unwrap(),
        squote: Regex::new(r#"'([^'\r\n]{2,})'"#).unwrap(),
        word: Regex::new(r#"[^\[\](){}=$ \t\r\n\u{2500}-\u{27BF}\u{E000}-\u{F8FF}⋅↴│]+"#).unwrap(),
        exclude_path: Regex::new(r"^(?:[kmgKMG]/s|\d+/\d+)$|[kmgKMG]/s$").unwrap(),
    })
}

const LSTRIP: &[char] = &[
    ',', ':', ';', '(', ')', '[', ']', '{', '}', '<', '>', '\'', '"', '|', '`',
];
const RSTRIP: &[char] = &[
    ',', ':', ';', '(', ')', '[', ']', '{', '}', '<', '>', '\'', '"', '|', '`', '.',
];

fn trim_token(raw: &str, trim_dot: bool) -> (&str, usize) {
    let start_trimmed = raw.trim_start_matches(|c: char| LSTRIP.contains(&c));
    let lead_bytes = raw.len() - start_trimmed.len();
    let end_trimmed = if trim_dot {
        start_trimmed.trim_end_matches(|c: char| RSTRIP.contains(&c))
    } else {
        start_trimmed.trim_end_matches(|c: char| c != '.' && RSTRIP.contains(&c))
    };
    (end_trimmed, lead_bytes)
}

fn has_hex_letter(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'a'..=b'f'))
}

/// Scans a `ScreenGrid` for viewport hint targets (URLs, paths, SHAs, UUIDs, IPs, Docker, K8s).
/// Non-overlapping, priority-ordered, sorted bottom-to-top so shortest hints land near the cursor.
pub fn find_viewport_hints(grid: &ScreenGrid, row_offset: u16, avail_rows: u16) -> Vec<HintMatch> {
    let p = patterns();
    let max_row = row_offset.saturating_add(avail_rows);
    let specs: [(TokenKind, &Regex); 7] = [
        (TokenKind::Url, &p.url),
        (TokenKind::Uuid, &p.uuid),
        (TokenKind::Docker, &p.docker),
        (TokenKind::K8s, &p.k8s),
        (TokenKind::Path, &p.path),
        (TokenKind::Ip, &p.ip),
        (TokenKind::GitSha, &p.git_sha),
    ];

    let mut matches = Vec::new();
    for line in &grid.logical_lines {
        let mut occupied: Vec<(usize, usize)> = Vec::new();
        for (kind, re) in specs {
            for m in re.find_iter(&line.text) {
                let (cleaned, lead) = match kind {
                    TokenKind::Url => trim_token(m.as_str(), false),
                    TokenKind::Path => trim_token(m.as_str(), false),
                    _ => (m.as_str(), 0),
                };
                if cleaned.is_empty() {
                    continue;
                }
                if kind == TokenKind::Path && p.exclude_path.is_match(cleaned) {
                    continue;
                }
                if kind == TokenKind::GitSha && cleaned.len() < 10 && !has_hex_letter(cleaned) {
                    // Avoid matching pure 7-9 digit timestamps/IDs as git SHAs
                    continue;
                }
                let b_start = m.start() + lead;
                let b_end = b_start + cleaned.len();
                if occupied.iter().any(|&(s, e)| b_start < e && b_end > s) {
                    continue;
                }
                let Some((row, col)) = line.visual_pos(b_start) else {
                    continue;
                };
                if row < row_offset || row >= max_row {
                    continue;
                }
                let spans: Vec<(u16, u16, u16)> = line
                    .visual_spans(b_start, b_end)
                    .into_iter()
                    .filter(|&(r, _, _)| r >= row_offset && r < max_row)
                    .collect();
                if spans.is_empty() {
                    continue;
                }
                occupied.push((b_start, b_end));
                matches.push(HintMatch {
                    kind,
                    text: cleaned.to_string(),
                    row,
                    col,
                    spans,
                });
            }
        }
    }

    // Bottom-to-top, left-to-right so shortest home-row hints are closest to the prompt.
    matches.sort_by(|a, b| b.row.cmp(&a.row).then_with(|| a.col.cmp(&b.col)));
    matches
}

/// Scans a `ScreenGrid` for 2-char smartcase Leap targets across the visible screen.
/// Captures the surrounding token as `text` (for copy/open/edit/paste) while anchoring
/// the hint badge and `(row, col)` at the exact 2-char match position.
pub fn find_leap_targets(
    grid: &ScreenGrid,
    c1: char,
    c2: char,
    row_offset: u16,
    avail_rows: u16,
) -> Vec<HintMatch> {
    let max_row = row_offset.saturating_add(avail_rows);
    let case_sensitive = c1.is_uppercase() || c2.is_uppercase();
    let needle = if case_sensitive {
        format!("{c1}{c2}")
    } else {
        format!("{}{}", c1.to_lowercase(), c2.to_lowercase())
    };
    let p = patterns();

    let mut matches = Vec::new();
    for line in &grid.logical_lines {
        let chars: Vec<(usize, char)> = line.text.char_indices().collect();
        if chars.len() < 2 {
            continue;
        }
        // Pre-compute word spans so each 2-char hit inherits its surrounding token.
        let words: Vec<(usize, usize, &str)> = p
            .word
            .find_iter(&line.text)
            .filter_map(|m| {
                let (cleaned, lead) = trim_token(m.as_str(), true);
                if cleaned.is_empty() {
                    None
                } else {
                    let s = m.start() + lead;
                    Some((s, s + cleaned.len(), cleaned))
                }
            })
            .collect();

        let mut i = 0;
        while i + 1 < chars.len() {
            let (b_start, ch1) = chars[i];
            let (b_mid, ch2) = chars[i + 1];
            let b_end = b_mid + ch2.len_utf8();
            let pair = if case_sensitive {
                format!("{ch1}{ch2}")
            } else {
                format!("{}{}", ch1.to_lowercase(), ch2.to_lowercase())
            };
            if pair == needle {
                if let Some((row, col)) = line.visual_pos(b_start) {
                    if row >= row_offset && row < max_row {
                        let (tok_text, tok_start, tok_end) = words
                            .iter()
                            .find(|&&(ws, we, _)| b_start >= ws && b_start < we)
                            .map(|&(ws, we, t)| (t, ws, we))
                            .unwrap_or((&line.text[b_start..b_end], b_start, b_end));
                        let spans: Vec<(u16, u16, u16)> = line
                            .visual_spans(tok_start, tok_end)
                            .into_iter()
                            .filter(|&(r, _, _)| r >= row_offset && r < max_row)
                            .collect();
                        if !spans.is_empty() {
                            matches.push(HintMatch {
                                kind: classify_token(tok_text),
                                text: tok_text.to_string(),
                                row,
                                col,
                                spans,
                            });
                            // Skip overlapping identical pair at i+1 (e.g. "aaa" for "aa")
                            i += 2;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
    }

    matches.sort_by(|a, b| b.row.cmp(&a.row).then_with(|| a.col.cmp(&b.col)));
    matches
}

pub fn classify_token(s: &str) -> TokenKind {
    let p = patterns();
    if p.url.is_match(s) && s.starts_with("http")
        || s.starts_with("ssh://")
        || s.starts_with("file:///")
    {
        TokenKind::Url
    } else if p.path.is_match(s) && s.contains('/') && !p.exclude_path.is_match(s) {
        TokenKind::Path
    } else if p.uuid.is_match(s) {
        TokenKind::Uuid
    } else if p.ip.is_match(s) {
        TokenKind::Ip
    } else {
        TokenKind::Word
    }
}

/// Extracts deduplicated tokens/lines newest-first for `fzf`.
pub fn extract_items(text: &str, filter: FilterKind) -> Vec<ExtractItem> {
    let p = patterns();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<ExtractItem> = Vec::new();

    let mut push = |tok: &str, kind: TokenKind, is_alt: bool| {
        if tok.is_empty() {
            return;
        }
        if seen.insert(tok.to_string()) {
            out.push(ExtractItem {
                text: tok.to_string(),
                kind,
                is_alt,
            });
        }
    };

    // Walk lines newest-first so most recent terminal output appears at the top of fzf.
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if filter == FilterKind::Line {
            push(trimmed, TokenKind::Line, false);
            continue;
        }

        if matches!(filter, FilterKind::All | FilterKind::Url) {
            for m in p.url.find_iter(line) {
                let (tok, _) = trim_token(m.as_str(), false);
                if tok.len() >= 5 {
                    push(tok, TokenKind::Url, false);
                    if let Some(caps) = p.url_host.captures(tok) {
                        if let Some(host) = caps.get(1) {
                            push(host.as_str(), TokenKind::Url, true);
                        }
                    }
                }
            }
        }

        if matches!(filter, FilterKind::All | FilterKind::Path) {
            for m in p.path.find_iter(line) {
                let (tok, _) = trim_token(m.as_str(), false);
                if tok.len() >= 4 && !p.exclude_path.is_match(tok) {
                    push(tok, TokenKind::Path, false);
                }
            }
        }

        if matches!(filter, FilterKind::All | FilterKind::Quote) {
            for caps in p.quote.captures_iter(line) {
                if let Some(full) = caps.get(0) {
                    push(full.as_str(), TokenKind::Quote, false);
                }
                if let Some(inner) = caps.get(1) {
                    push(inner.as_str(), TokenKind::Quote, true);
                }
            }
        }

        if matches!(filter, FilterKind::All | FilterKind::SQuote) {
            for caps in p.squote.captures_iter(line) {
                if let Some(full) = caps.get(0) {
                    push(full.as_str(), TokenKind::SQuote, false);
                }
                if let Some(inner) = caps.get(1) {
                    push(inner.as_str(), TokenKind::SQuote, true);
                }
            }
        }

        if matches!(filter, FilterKind::All) {
            for m in p.uuid.find_iter(line) {
                push(m.as_str(), TokenKind::Uuid, false);
            }
            for m in p.docker.find_iter(line) {
                push(m.as_str(), TokenKind::Docker, false);
            }
            for m in p.k8s.find_iter(line) {
                push(m.as_str(), TokenKind::K8s, false);
            }
            for m in p.ip.find_iter(line) {
                push(m.as_str(), TokenKind::Ip, false);
            }
            for m in p.git_sha.find_iter(line) {
                if m.as_str().len() >= 10 || has_hex_letter(m.as_str()) {
                    push(m.as_str(), TokenKind::GitSha, false);
                }
            }
        }

        if filter == FilterKind::Word {
            for m in p.word.find_iter(line) {
                let (tok, _) = trim_token(m.as_str(), true);
                if tok.len() >= 5 {
                    push(tok, TokenKind::Word, false);
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc8_follows_plain_urls_in_filter_cycle() {
        assert_eq!(FilterKind::from_str_loose("osc8"), FilterKind::Osc8);
        assert_eq!(FilterKind::Url.next(), FilterKind::Osc8);
        assert_eq!(FilterKind::Osc8.next(), FilterKind::Path);
        assert_eq!(FilterKind::ORDER.last(), Some(&FilterKind::All));
    }

    #[test]
    fn extracts_urls_paths_shas_and_excludes_noise() {
        let sample = "speed 5k/s page 1/2\n\
            loaded /etc/edge-proxy/routes.yaml ~/dev/rex-grapple ~/.zshrc ./Cargo.toml\n\
            GET https://api.acme.dev/v2/orders/99184a7c commit=8f4c9a2d\n\
            msg=\"hello world\" pod=edge-proxy-7d9b6c4f8-xk2p9";
        let all = extract_items(sample, FilterKind::All);
        let texts: Vec<&str> = all.iter().map(|i| i.text.as_str()).collect();
        assert!(texts.contains(&"https://api.acme.dev/v2/orders/99184a7c"));
        assert!(texts.contains(&"api.acme.dev"));
        assert!(texts.contains(&"/etc/edge-proxy/routes.yaml"));
        assert!(texts.contains(&"~/dev/rex-grapple"));
        assert!(texts.contains(&"~/.zshrc"));
        assert!(texts.contains(&"./Cargo.toml"));
        assert!(texts.contains(&"8f4c9a2d"));
        assert!(texts.contains(&"hello world"));
        assert!(texts.contains(&"edge-proxy-7d9b6c4f8-xk2p9"));
        assert!(!texts.contains(&"5k/s"));
        assert!(!texts.contains(&"1/2"));
    }

    #[test]
    fn viewport_hints_preserves_tilde_prefix() {
        let grid = ScreenGrid::from_vt(
            "edit ~/dev/rex-grapple/src/main.rs:10:2 and ~/.zshrc",
            2,
            80,
        );
        let hints = find_viewport_hints(&grid, 0, 2);
        let texts: Vec<&str> = hints.iter().map(|h| h.text.as_str()).collect();
        assert!(
            texts.contains(&"~/dev/rex-grapple/src/main.rs:10:2"),
            "got {texts:?}"
        );
        assert!(texts.contains(&"~/.zshrc"), "got {texts:?}");
    }

    #[test]
    fn leap_smartcase_matching() {
        let grid = ScreenGrid::from_vt("foo Bar baz FooBar", 2, 40);
        let lower = find_leap_targets(&grid, 'f', 'o', 0, 2);
        assert_eq!(lower.len(), 2);
        let upper = find_leap_targets(&grid, 'F', 'o', 0, 2);
        assert_eq!(upper.len(), 1);
        assert_eq!(upper[0].text, "FooBar");
        let mid = find_leap_targets(&grid, 'b', 'a', 0, 2);
        assert_eq!(mid.len(), 3); // Bar, baz, FooBar

        let multi = ScreenGrid::from_vt("prayagmatic@Prayags-MacBook-Pro", 2, 40);
        let hits = find_leap_targets(&multi, 'p', 'r', 0, 2);
        let cols: Vec<u16> = hits.iter().map(|h| h.col).collect();
        assert_eq!(cols, vec![0, 12, 28]);
    }
}
