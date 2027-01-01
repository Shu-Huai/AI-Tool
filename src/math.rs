//! 数学公式保护：在 Markdown 解析前把公式换成占位符，渲染后再还原为带原始 TeX 的元素。
//!
//! 识别发生在 Markdown 之前，所以公式里的下划线、星号与反斜杠不会被当成强调或转义。

const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';

const DISPLAY_ENVIRONMENTS: [&str; 15] = [
    "equation", "equation*", "align", "align*", "alignat", "alignat*", "gather", "gather*",
    "multline", "multline*", "flalign", "flalign*", "eqnarray", "eqnarray*", "displaymath",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub tex: String,
    pub display: bool,
}

/// 把源里的公式替换成私有区占位符，返回受保护文本与按序号排列的公式。
pub fn protect(source: &str) -> (String, Vec<Piece>) {
    let mut output = String::with_capacity(source.len());
    let mut pieces: Vec<Piece> = Vec::new();
    let mut index = 0usize;
    while index < source.len() {
        if index == 0 || source.as_bytes()[index - 1] == b'\n' {
            if let Some(fence) = opening_fence(source, index) {
                let Fence { ch, run, info_start, line_end } = fence;
                let info = source[info_start..line_end].trim();
                let language = info.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                let math_fence = matches!(language.as_str(), "math" | "latex" | "tex");
                let content_start = match source[line_end..].find('\n') {
                    Some(offset) => line_end + offset + 1,
                    None => {
                        // 没有换行的围栏没有闭合，整段保持原文。
                        output.push_str(&source[index..]);
                        break;
                    }
                };
                match closing_fence(source, content_start, ch, run) {
                    Some((content_end, after)) => {
                        let body = source[content_start..content_end].trim();
                        if math_fence && !body.is_empty() {
                            push_piece(&mut output, &mut pieces, body.to_owned(), true);
                        } else {
                            // 普通围栏（含 chart / mermaid）整段原样留给 Markdown 渲染。
                            output.push_str(&source[index..after]);
                        }
                        index = after;
                        continue;
                    }
                    None => {
                        output.push_str(&source[index..]);
                        break;
                    }
                }
            }
        }
        let Some(character) = next_char(source, index) else { break };
        match character {
            '`' => {
                let run = byte_run(source, index, b'`');
                match inline_code_end(source, index + run, run) {
                    Some(end) => {
                        output.push_str(&source[index..end]);
                        index = end;
                    }
                    None => {
                        output.push_str(&source[index..index + run]);
                        index += run;
                    }
                }
            }
            '\\' => {
                if let Some((tex, display, end)) = backslash_piece(source, index) {
                    push_piece(&mut output, &mut pieces, tex, display);
                    index = end;
                } else {
                    let end = after_escape(source, index);
                    output.push_str(&source[index..end]);
                    index = end;
                }
            }
            '$' => {
                if source[index..].starts_with("$$") {
                    match double_dollar_end(source, index + 2) {
                        Some((close_start, end)) => {
                            push_piece(&mut output, &mut pieces, source[index + 2..close_start].to_owned(), true);
                            index = end;
                        }
                        None => {
                            output.push_str("$$");
                            index += 2;
                        }
                    }
                } else if let Some((close_start, end)) = inline_dollar_end(source, index) {
                    push_piece(&mut output, &mut pieces, source[index + 1..close_start].to_owned(), false);
                    index = end;
                } else {
                    output.push('$');
                    index += 1;
                }
            }
            _ => {
                output.push(character);
                index += character.len_utf8();
            }
        }
    }
    (output, pieces)
}

fn push_piece(output: &mut String, pieces: &mut Vec<Piece>, tex: String, display: bool) {
    let slot = pieces.len();
    pieces.push(Piece { tex, display });
    output.push(OPEN);
    output.push('M');
    output.push_str(&slot.to_string());
    output.push(CLOSE);
}

/// 在 `safe_html` 之后还原占位符；生成的标签内容全部经过转义。
pub fn restore(html: &str, pieces: &[Piece]) -> String {
    if pieces.is_empty() {
        return html.to_owned();
    }
    let mut output = String::with_capacity(html.len() + pieces.len() * 64);
    let mut rest = html;
    while let Some(start) = rest.find(OPEN) {
        output.push_str(&rest[..start]);
        let after_open = &rest[start + OPEN.len_utf8()..];
        let Some(close) = after_open.find(CLOSE) else {
            output.push_str(&rest[start..]);
            return output;
        };
        let slot = after_open[..close].strip_prefix('M').and_then(|digits| digits.parse::<usize>().ok());
        match slot.and_then(|slot| pieces.get(slot)) {
            Some(piece) => {
                output.push_str(&render_piece(piece));
                rest = &after_open[close + CLOSE.len_utf8()..];
            }
            None => {
                output.push(OPEN);
                rest = after_open;
            }
        }
    }
    output.push_str(rest);
    output
}

fn render_piece(piece: &Piece) -> String {
    let class = if piece.display { "math math-display" } else { "math math-inline" };
    let fallback = if piece.display { format!("$${}$$", piece.tex) } else { format!("${}$", piece.tex) };
    format!(
        "<span class=\"{class}\" data-math-state=\"pending\" data-tex=\"{}\">{}</span>",
        crate::render::escape(&piece.tex),
        crate::render::escape(&fallback),
    )
}

struct Fence {
    ch: char,
    run: usize,
    info_start: usize,
    line_end: usize,
}

/// `index` 在行首时判断这里是否是一个围栏开头（最多 3 个空格缩进）。
fn opening_fence(source: &str, index: usize) -> Option<Fence> {
    let bytes = source.as_bytes();
    let mut cursor = index;
    let mut spaces = 0;
    while cursor < bytes.len() && bytes[cursor] == b' ' && spaces < 4 {
        cursor += 1;
        spaces += 1;
    }
    if spaces >= 4 || cursor >= bytes.len() {
        return None;
    }
    let ch = bytes[cursor] as char;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = byte_run(source, cursor, ch as u8);
    if run < 3 {
        return None;
    }
    let info_start = cursor + run;
    let line_end = source[info_start..].find('\n').map_or(source.len(), |offset| info_start + offset);
    Some(Fence { ch, run, info_start, line_end })
}

/// 从正文起点找闭合围栏，返回（正文终点，闭合行之后的位置）。
fn closing_fence(source: &str, content_start: usize, ch: char, run: usize) -> Option<(usize, usize)> {
    let mut line_start = content_start;
    while line_start <= source.len() {
        let line_end = source[line_start..].find('\n').map_or(source.len(), |offset| line_start + offset);
        let line = &source[line_start..line_end];
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let run_here = byte_run(trimmed, 0, ch as u8);
        if indent <= 3 && run_here >= run && trimmed[run_here..].trim().is_empty() {
            let after = if line_end < source.len() { line_end + 1 } else { source.len() };
            return Some((line_start, after));
        }
        if line_end >= source.len() {
            break;
        }
        line_start = line_end + 1;
    }
    None
}

fn byte_run(source: &str, index: usize, byte: u8) -> usize {
    source.as_bytes()[index..].iter().take_while(|value| **value == byte).count()
}

fn next_char(source: &str, index: usize) -> Option<char> {
    source.get(index..).and_then(|rest| rest.chars().next())
}

/// 跳过转义对（反斜杠加下一个字符）。
fn after_escape(source: &str, index: usize) -> usize {
    let mut cursor = index + 1;
    if let Some(next) = next_char(source, cursor) {
        cursor += next.len_utf8();
    }
    cursor
}

fn inline_code_end(source: &str, start: usize, run: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = start;
    while cursor < source.len() {
        if bytes[cursor] == b'`' {
            let here = byte_run(source, cursor, b'`');
            if here == run {
                return Some(cursor + here);
            }
            cursor += here;
        } else {
            let character = next_char(source, cursor)?;
            cursor += character.len_utf8();
        }
    }
    None
}

fn backslash_piece(source: &str, index: usize) -> Option<(String, bool, usize)> {
    let rest = &source[index..];
    if rest.starts_with("\\(") {
        let (close_start, end) = backslash_delimiter_end(source, index + 2, "\\)")?;
        let content = &source[index + 2..close_start];
        if content.trim().is_empty() {
            return None;
        }
        return Some((content.to_owned(), false, end));
    }
    if rest.starts_with("\\[") {
        let (close_start, end) = backslash_delimiter_end(source, index + 2, "\\]")?;
        let content = &source[index + 2..close_start];
        if content.trim().is_empty() {
            return None;
        }
        return Some((content.to_owned(), true, end));
    }
    let after_begin = rest.strip_prefix("\\begin{")?;
    let close_brace = after_begin.find('}')?;
    let environment = &after_begin[..close_brace];
    if !DISPLAY_ENVIRONMENTS.contains(&environment) {
        return None;
    }
    let body_start = index + "\\begin{".len() + close_brace + 1;
    let marker = format!("\\end{{{environment}}}");
    let offset = source[body_start..].find(&marker)?;
    let body_end = body_start + offset;
    if source[body_start..body_end].trim().is_empty() {
        return None;
    }
    Some((source[index..body_end + marker.len()].to_owned(), true, body_end + marker.len()))
}

fn backslash_delimiter_end(source: &str, start: usize, close: &str) -> Option<(usize, usize)> {
    let mut cursor = start;
    while cursor < source.len() {
        if source[cursor..].starts_with(close) {
            return Some((cursor, cursor + close.len()));
        }
        let character = next_char(source, cursor)?;
        if character == '\\' {
            cursor = after_escape(source, cursor);
        } else {
            cursor += character.len_utf8();
        }
    }
    None
}

fn double_dollar_end(source: &str, start: usize) -> Option<(usize, usize)> {
    let mut cursor = start;
    while cursor < source.len() {
        if source[cursor..].starts_with("$$") {
            let content = &source[start..cursor];
            if content.trim().is_empty() {
                return None;
            }
            return Some((cursor, cursor + 2));
        }
        let character = next_char(source, cursor)?;
        if character == '\\' {
            cursor = after_escape(source, cursor);
        } else {
            cursor += character.len_utf8();
        }
    }
    None
}

/// 行内 `$…$`：开 `$` 后非空白，闭 `$` 前非空白且后非数字，不跨行。
fn inline_dollar_end(source: &str, open: usize) -> Option<(usize, usize)> {
    let first = next_char(source, open + 1)?;
    if first.is_whitespace() || first == '$' {
        return None;
    }
    let mut cursor = open + 1;
    while cursor < source.len() {
        let character = next_char(source, cursor)?;
        if character == '\n' || character == '\r' {
            return None;
        }
        if character == '\\' {
            cursor = after_escape(source, cursor);
            continue;
        }
        if character == '$' {
            let previous = source[..cursor].chars().next_back()?;
            let following = next_char(source, cursor + 1);
            let content = &source[open + 1..cursor];
            if !content.is_empty() && !previous.is_whitespace() && !following.is_some_and(|value| value.is_ascii_digit()) {
                return Some((cursor, cursor + 1));
            }
            return None;
        }
        cursor += character.len_utf8();
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::render::markdown;

    fn tex(html: &str) -> Vec<String> {
        html.match_indices("data-tex=\"").map(|(start, _)| {
            let rest = &html[start + "data-tex=\"".len()..];
            rest[..rest.find('"').unwrap()]
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        }).collect()
    }

    #[test]
    fn inline_dollar_keeps_tex_source() {
        let html = markdown("质能方程 $E = mc^2$ 与 $x_i^2 + \\frac{1}{2}$。");
        assert_eq!(tex(&html), ["E = mc^2", "x_i^2 + \\frac{1}{2}"]);
        assert!(html.contains("class=\"math math-inline\""));
        assert!(html.contains(">$x_i^2 + \\frac{1}{2}$</span>"), "{html}");
        assert!(!html.contains("<em>"), "{html}");
    }

    #[test]
    fn display_dollar_and_environments() {
        let html = markdown("前文\n\n$$\n\\sum_{i=1}^{n} i\n$$\n\n\\begin{align}a &= b \\\\ c &= d\\end{align}\n");
        assert_eq!(tex(&html).len(), 2);
        assert!(html.contains("class=\"math math-display\""));
        assert!(tex(&html)[0].contains("\\sum_{i=1}^{n} i"));
        assert_eq!(tex(&html)[1], "\\begin{align}a &= b \\\\ c &= d\\end{align}");
    }

    #[test]
    fn backslash_delimiters_and_math_fence() {
        let html = markdown("行内 \\(a+b\\) 与块 \\[c^2\\]\n\n```math\ne^{i\\pi}+1=0\n```\n\n```latex\n\\begin{pmatrix}1&0\\\\0&1\\end{pmatrix}\n```\n");
        assert_eq!(tex(&html), ["a+b", "c^2", "e^{i\\pi}+1=0", "\\begin{pmatrix}1&0\\\\0&1\\end{pmatrix}"]);
        assert_eq!(html.matches("math-display").count(), 3);
        assert_eq!(html.matches("math-inline").count(), 1);
    }

    #[test]
    fn code_and_escapes_are_left_alone() {
        let html = markdown("行内 `$x$` 与转义 \\$5 与货币 $5 和 $6，价格 $5-$6。\n\n```rust\nlet s = \"$y$\";\n```\n");
        assert!(tex(&html).is_empty(), "{html}");
        assert!(html.contains("$x$"));
        assert!(html.contains("$5 和 $6"));
    }

    #[test]
    fn unclosed_formulas_stay_as_text() {
        let html = markdown("坏的 $x + 1 和 $$y 与 \\(z 与 \\begin{align}a");
        assert!(tex(&html).is_empty(), "{html}");
        assert!(html.contains("$x + 1"));
        assert!(html.contains("$$y"));
    }

    #[test]
    fn math_inside_table_cell_and_escaping() {
        let html = markdown("| 列 |\n| --- |\n| $a_1$ |\n\n<script>alert(1)</script> $x<y$");
        assert_eq!(tex(&html), ["a_1", "x<y"]);
        assert!(html.contains("<td><span class=\"math math-inline\""), "{html}");
        assert!(!html.contains("<script>alert(1)</script>"), "{html}");
    }

    #[test]
    fn chart_fence_is_not_scanned_for_math() {
        let html = markdown("```chart\n{\"title\":\"$x$\",\"series\":[]}\n```\n");
        assert!(tex(&html).is_empty());
        assert!(html.contains("data-rich=\"chart\""));
    }
}
