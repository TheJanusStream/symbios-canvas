//! A small Markdown renderer of the canvas's own, as no Markdown crate is at hand for egui 0.36: headings,
//! paragraphs, emphasis, strong text, inline code, fenced code blocks, bullet and numbered lists, quotes, rules and
//! links. A link shows its text and where it leads, and is never opened: the canvas opens nothing a content names.
//!
//! [`parse`] reads the source into [`Block`]s once, when the content is loaded; [`draw`] lays them out each frame.

use bevy_egui::egui;

/// One block of a Markdown document.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// A heading, of level 1 to 6.
    Heading { level: u8, spans: Vec<Span> },
    /// A paragraph.
    Paragraph(Vec<Span>),
    /// A fenced code block, as written.
    Code(String),
    /// One item of a list, at its depth: 0 for the outermost.
    Item {
        depth: usize,
        /// Its number in a numbered list; `None` in a bullet list.
        number: Option<u64>,
        spans: Vec<Span>,
    },
    /// A quote.
    Quote(Vec<Span>),
    /// A rule across the page.
    Rule,
}

impl Block {
    /// About how many bytes the block holds.
    pub fn bytes(&self) -> usize {
        let of_spans = |spans: &[Span]| {
            spans
                .iter()
                .map(|span| {
                    size_of::<Span>() + span.text.len() + span.link.as_ref().map_or(0, String::len)
                })
                .sum::<usize>()
        };
        size_of::<Self>()
            + match self {
                Self::Heading { spans, .. }
                | Self::Paragraph(spans)
                | Self::Item { spans, .. }
                | Self::Quote(spans) => of_spans(spans),
                Self::Code(code) => code.len(),
                Self::Rule => 0,
            }
    }
}

/// A run of text in one style.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    /// Where a link leads.
    pub link: Option<String>,
}

/// Reads a Markdown source into blocks.
pub fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // The lines of the paragraph or quote being read, and which of the two it is.
    let mut open: Vec<&str> = Vec::new();
    let mut quoting = false;
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let fence = ["```", "~~~"]
            .into_iter()
            .find(|fence| trimmed.starts_with(fence));
        let quoted = trimmed.strip_prefix('>');
        // A line that starts a block of its own ends the paragraph or quote before it.
        let starts_own = trimmed.is_empty()
            || fence.is_some()
            || heading(trimmed).is_some()
            || is_rule(trimmed)
            || list_item(line).is_some()
            || quoted.is_some() != quoting;
        if starts_own && !open.is_empty() {
            close(&mut blocks, &mut open, quoting);
        }
        if let Some(fence) = fence {
            let mut code = Vec::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with(fence) {
                    break;
                }
                code.push(line.get(indent.min(leading_spaces(line))..).unwrap_or(line));
            }
            blocks.push(Block::Code(code.join("\n")));
        } else if trimmed.is_empty() {
            quoting = false;
        } else if let Some((level, text)) = heading(trimmed) {
            blocks.push(Block::Heading {
                level,
                spans: inline(text),
            });
        } else if is_rule(trimmed) {
            blocks.push(Block::Rule);
        } else if let Some((depth, number, text)) = list_item(line) {
            blocks.push(Block::Item {
                depth,
                number,
                spans: inline(text),
            });
        } else if let Some(text) = quoted {
            quoting = true;
            open.push(text.strip_prefix(' ').unwrap_or(text));
        } else if let Some(Block::Item { spans, .. }) =
            blocks.last_mut().filter(|_| open.is_empty() && indent > 0)
        {
            // A line indented under a list item goes on with it.
            spans.push(Span {
                text: " ".into(),
                ..Span::default()
            });
            spans.extend(inline(trimmed));
        } else {
            quoting = false;
            open.push(line);
        }
    }
    if !open.is_empty() {
        close(&mut blocks, &mut open, quoting);
    }
    blocks
}

/// Ends the paragraph or quote whose lines are `open`: its lines join with a space, or with a line break after a
/// line that ends in two spaces or a backslash.
fn close(blocks: &mut Vec<Block>, open: &mut Vec<&str>, quoting: bool) {
    let mut text = String::new();
    for (index, line) in open.iter().enumerate() {
        let hard = line.ends_with("  ") || line.ends_with('\\');
        let line = line.trim_end().trim_end_matches('\\').trim_start();
        text.push_str(line);
        if index + 1 < open.len() {
            text.push(if hard { '\n' } else { ' ' });
        }
    }
    open.clear();
    let spans = inline(&text);
    blocks.push(if quoting {
        Block::Quote(spans)
    } else {
        Block::Paragraph(spans)
    });
}

fn leading_spaces(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// A heading's level and text: `#` to `######`, a space, and the text, without closing `#`s.
fn heading(line: &str) -> Option<(u8, &str)> {
    let level = line.bytes().take_while(|byte| *byte == b'#').count();
    let rest = line.get(level..)?;
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim_end();
    Some((u8::try_from(level).ok()?, text))
}

/// Whether the line is a rule: three or more of one of `-`, `*` or `_`, with spaces between them if any.
fn is_rule(line: &str) -> bool {
    let marks: Vec<char> = line.chars().filter(|char| !char.is_whitespace()).collect();
    marks.len() >= 3
        && ['-', '*', '_']
            .into_iter()
            .any(|mark| marks.iter().all(|char| *char == mark))
}

/// A list item's depth, its number in a numbered list, and its text: `-`, `*` or `+`, or digits and `.` or `)`, then
/// a space. Two spaces of indent make one level of depth.
fn list_item(line: &str) -> Option<(usize, Option<u64>, &str)> {
    let trimmed = line.trim_start();
    let depth = leading_spaces(line) / 2;
    if let Some(text) = ["- ", "* ", "+ "]
        .into_iter()
        .find_map(|mark| trimmed.strip_prefix(mark))
    {
        return Some((depth, None, text.trim()));
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    let rest = trimmed.get(digits..)?;
    let text = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    let number = trimmed.get(..digits)?.parse().ok()?;
    (1..=9)
        .contains(&digits)
        .then_some((depth, Some(number), text.trim()))
}

/// The spans of a line of text: `` `code` ``, `**strong**` or `__strong__`, `*emphasis*` or `_emphasis_`,
/// `[text](url)`, an image's alt text for `![alt](url)`, and `\` before a mark to show the mark. A mark without its
/// closing one is shown as written, and so is `_` inside a word, as in `snake_case`.
///
/// The line is read in one pass, however its marks fall: where each mark's partner stands is found beforehand
/// ([`Marks`]), so that no mark sends a search to the end of the line.
pub fn inline(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut style = Span::default();
    let mut run = String::new();
    let chars: Vec<char> = text.chars().collect();
    let marks = Marks::of(&chars);
    let mut at = 0;
    while at < chars.len() {
        let char = chars[at];
        let next = chars.get(at + 1).copied();
        let before = at.checked_sub(1).map(|index| chars[index]);
        if char == '\\' && next.is_some_and(|next| next.is_ascii_punctuation()) {
            run.extend(next);
            at += 2;
            continue;
        }
        if char == '`'
            && let Some(end) = marks.next(at + 1, Next::Tick)
        {
            push(&mut spans, &mut run, &style);
            spans.push(Span {
                text: chars[at + 1..end].iter().collect(),
                code: true,
                ..style.clone()
            });
            at = end + 1;
            continue;
        }
        if let Some((shown, link, end)) = link_at(&chars, &marks, at) {
            push(&mut spans, &mut run, &style);
            let mut linked = inline(&shown);
            for span in &mut linked {
                span.strong |= style.strong;
                span.emphasis |= style.emphasis || char == '!';
                span.link = link.clone();
            }
            spans.extend(linked);
            at = end;
            continue;
        }
        if matches!(char, '*' | '_') {
            let double = next == Some(char);
            let width = if double { 2 } else { 1 };
            let open = if double { style.strong } else { style.emphasis };
            let after = chars.get(at + width).copied();
            let in_word = char == '_'
                && before.is_some_and(char::is_alphanumeric)
                && after.is_some_and(char::is_alphanumeric);
            let can_open = !open
                && after.is_some_and(|after| !after.is_whitespace())
                && marks.closes_after(char, double, at + width);
            let can_close = open && before.is_some_and(|before| !before.is_whitespace());
            if !in_word && (can_open || can_close) {
                push(&mut spans, &mut run, &style);
                if double {
                    style.strong = !style.strong;
                } else {
                    style.emphasis = !style.emphasis;
                }
                at += width;
                continue;
            }
        }
        run.push(char);
        at += 1;
    }
    push(&mut spans, &mut run, &style);
    spans
}

/// Adds the run of text read so far as a span in `style`.
fn push(spans: &mut Vec<Span>, run: &mut String, style: &Span) {
    if !run.is_empty() {
        spans.push(Span {
            text: std::mem::take(run),
            ..style.clone()
        });
    }
}

/// Where a line's marks stand, found in one pass over it before it is read.
struct Marks {
    /// For each place in the line, and the place past its end: where the next backtick, `]` and `)` stand from
    /// there on, by [`Next`].
    next: Vec<[Option<usize>; 3]>,
    /// The last place where each of `*`, `**`, `_` and `__` can close, after a character that is not a space, by
    /// [`Marks::slot`].
    last_close: [Option<usize>; 4],
}

/// A mark whose next place [`Marks`] knows.
#[derive(Clone, Copy)]
enum Next {
    Tick,
    Bracket,
    Paren,
}

impl Marks {
    fn of(chars: &[char]) -> Self {
        let mut next = vec![[None; 3]; chars.len() + 1];
        for at in (0..chars.len()).rev() {
            let mut here = next[at + 1];
            match chars[at] {
                '`' => here[Next::Tick as usize] = Some(at),
                ']' => here[Next::Bracket as usize] = Some(at),
                ')' => here[Next::Paren as usize] = Some(at),
                _ => {}
            }
            next[at] = here;
        }
        let mut last_close = [None; 4];
        for at in 1..chars.len() {
            let mark = chars[at];
            if !matches!(mark, '*' | '_') || chars[at - 1].is_whitespace() {
                continue;
            }
            for double in [false, true] {
                let width = if double { 2 } else { 1 };
                if double && chars.get(at + 1) != Some(&mark) {
                    continue;
                }
                // As in `inline`: an `_` between two letters or digits is part of a word, as in snake_case, and
                // closes nothing.
                let in_word = mark == '_'
                    && chars[at - 1].is_alphanumeric()
                    && chars
                        .get(at + width)
                        .is_some_and(|after| after.is_alphanumeric());
                if !in_word {
                    last_close[Self::slot(mark, double)] = Some(at);
                }
            }
        }
        Self { next, last_close }
    }

    /// Where the next `mark` stands from `from` on.
    fn next(&self, from: usize, mark: Next) -> Option<usize> {
        self.next.get(from).and_then(|next| next[mark as usize])
    }

    /// Whether `mark`, doubled or single, can close somewhere past `from`. That is so when the last place it can
    /// close lies past `from`, and so one pass finds it for every place.
    fn closes_after(&self, mark: char, double: bool, from: usize) -> bool {
        self.last_close[Self::slot(mark, double)].is_some_and(|last| last > from)
    }

    fn slot(mark: char, double: bool) -> usize {
        let single = if mark == '*' { 0 } else { 2 };
        single + usize::from(double)
    }
}

/// A link at `at`, `[text](url)` or `![alt](url)`: its text, where it leads, and where it ends.
fn link_at(chars: &[char], marks: &Marks, at: usize) -> Option<(String, Option<String>, usize)> {
    let open = if chars[at] == '!' { at + 1 } else { at };
    if chars.get(open) != Some(&'[') {
        return None;
    }
    let close = marks.next(open + 1, Next::Bracket)?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = marks.next(close + 2, Next::Paren)?;
    let target: String = chars[close + 2..end].iter().collect();
    Some((
        chars[open + 1..close].iter().collect(),
        Some(target.trim().to_owned()).filter(|target| !target.is_empty()),
        end + 1,
    ))
}

/// Draws the blocks, at most `most` of them, and says how many more there are.
pub fn draw(ui: &mut egui::Ui, blocks: &[Block], most: usize) {
    for block in blocks.iter().take(most) {
        match block {
            Block::Heading { level, spans } => {
                let size = match level {
                    1 => 1.6,
                    2 => 1.35,
                    3 => 1.15,
                    _ => 1.0,
                };
                ui.add_space(4.0);
                ui.add(egui::Label::new(job(ui, spans, size, true)).wrap());
            }
            Block::Paragraph(spans) => {
                ui.add(egui::Label::new(job(ui, spans, 1.0, false)).wrap());
            }
            Block::Code(code) => {
                egui::Frame::new()
                    .fill(ui.visuals().code_bg_color)
                    .inner_margin(6.0)
                    .corner_radius(4.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(code).monospace()).wrap());
                    });
            }
            Block::Item {
                depth,
                number,
                spans,
            } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(12.0 + 16.0 * *depth as f32);
                    let mark = number.map_or_else(|| "•".to_owned(), |number| format!("{number}."));
                    ui.label(mark);
                    ui.add(egui::Label::new(job(ui, spans, 1.0, false)).wrap());
                });
            }
            Block::Quote(spans) => {
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 10,
                        ..egui::Margin::ZERO
                    })
                    .stroke(egui::Stroke::NONE)
                    .show(ui, |ui| {
                        let response = ui.add(egui::Label::new(job(ui, spans, 1.0, false)).wrap());
                        let rect = response.rect;
                        ui.painter().vline(
                            rect.left() - 7.0,
                            rect.y_range(),
                            egui::Stroke::new(2.0, ui.visuals().weak_text_color()),
                        );
                    });
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }
    if blocks.len() > most {
        ui.weak(format!(
            "… {} more blocks; the whole document is kept",
            blocks.len() - most
        ));
    }
}

/// The spans as one piece of text to lay out, at `scale` times the body size, strong throughout for a heading.
fn job(ui: &egui::Ui, spans: &[Span], scale: f32, heading: bool) -> egui::text::LayoutJob {
    let style = ui.style();
    let body = egui::TextStyle::Body.resolve(style);
    let mono = egui::TextStyle::Monospace.resolve(style);
    let visuals = ui.visuals();
    let mut job = egui::text::LayoutJob::default();
    for span in spans {
        let mut font = if span.code {
            mono.clone()
        } else {
            body.clone()
        };
        font.size *= scale;
        let mut format = egui::TextFormat::simple(
            font,
            if span.strong || heading {
                visuals.strong_text_color()
            } else {
                visuals.text_color()
            },
        );
        format.italics = span.emphasis;
        if span.code {
            format.background = visuals.code_bg_color;
        }
        if span.link.is_some() {
            format.color = visuals.hyperlink_color;
            format.underline = egui::Stroke::new(1.0, visuals.hyperlink_color);
        }
        job.append(&span.text, 0.0, format);
        if let Some(target) = &span.link {
            let mut shown = egui::TextFormat::simple(
                egui::TextStyle::Small.resolve(style),
                visuals.weak_text_color(),
            );
            shown.italics = true;
            job.append(&format!(" ({target})"), 0.0, shown);
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Span {
        Span {
            text: text.into(),
            ..Span::default()
        }
    }

    #[test]
    fn blocks_are_read_from_their_marks() {
        let blocks = parse(
            "# The plan\n\nTwo ways\nto go.\n\n- left\n  - left again\n- right\n1. first\n2) second\n\n> a \
             quote\n> goes on\n\n---\n```rust\nfn main() {}\n```\nlast line  \nbroken",
        );

        assert_eq!(
            blocks,
            [
                Block::Heading {
                    level: 1,
                    spans: vec![plain("The plan")]
                },
                Block::Paragraph(vec![plain("Two ways to go.")]),
                Block::Item {
                    depth: 0,
                    number: None,
                    spans: vec![plain("left")]
                },
                Block::Item {
                    depth: 1,
                    number: None,
                    spans: vec![plain("left again")]
                },
                Block::Item {
                    depth: 0,
                    number: None,
                    spans: vec![plain("right")]
                },
                Block::Item {
                    depth: 0,
                    number: Some(1),
                    spans: vec![plain("first")]
                },
                Block::Item {
                    depth: 0,
                    number: Some(2),
                    spans: vec![plain("second")]
                },
                Block::Quote(vec![plain("a quote goes on")]),
                Block::Rule,
                Block::Code("fn main() {}".into()),
                Block::Paragraph(vec![plain("last line\nbroken")]),
            ]
        );
    }

    #[test]
    fn inline_marks_style_their_text_and_a_stray_mark_shows_as_written() {
        let spans =
            inline("a **strong** and *em* `co*de` [link](https://x.y) snake_case 2 * 3 \\*not\\*");

        let styled: Vec<(&str, bool, bool, bool, Option<&str>)> = spans
            .iter()
            .map(|span| {
                (
                    span.text.as_str(),
                    span.strong,
                    span.emphasis,
                    span.code,
                    span.link.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            styled,
            [
                ("a ", false, false, false, None),
                ("strong", true, false, false, None),
                (" and ", false, false, false, None),
                ("em", false, true, false, None),
                (" ", false, false, false, None),
                ("co*de", false, false, true, None),
                (" ", false, false, false, None),
                ("link", false, false, false, Some("https://x.y")),
                (" snake_case 2 * 3 *not*", false, false, false, None),
            ]
        );
        assert_eq!(inline("**open"), [plain("**open")]);
        assert_eq!(
            inline("![a red patch](p.png)"),
            [Span {
                text: "a red patch".into(),
                emphasis: true,
                link: Some("p.png".into()),
                ..Span::default()
            }]
        );
    }

    #[test]
    fn a_long_line_of_marks_that_never_close_reads_in_one_pass_as_written() {
        // Each of these marks once sent a search to the end of the line: minutes for a line this long.
        for line in [
            "[".repeat(200_000),
            "[x](".repeat(50_000),
            "*a ".repeat(100_000),
            "_a ".repeat(100_000),
        ] {
            assert_eq!(inline(&line), [plain(&line)]);
        }
    }

    #[test]
    fn a_mark_opens_only_where_a_partner_can_close_it_later() {
        let strong = |text: &str| Span {
            text: text.into(),
            strong: true,
            ..Span::default()
        };
        let emphasis = |text: &str| Span {
            text: text.into(),
            emphasis: true,
            ..Span::default()
        };

        assert_eq!(inline("*a* *b"), [emphasis("a"), plain(" *b")]);
        assert_eq!(inline("**a** and **b"), [strong("a"), plain(" and **b")]);
        assert_eq!(
            inline("*a *b* c"),
            [emphasis("a *b"), plain(" c")],
            "a mark after a space closes nothing"
        );
        assert_eq!(
            inline("_foo snake_case"),
            [plain("_foo snake_case")],
            "an `_` inside a word closes nothing"
        );
        assert_eq!(
            inline("_a_ snake_case"),
            [emphasis("a"), plain(" snake_case")]
        );
        assert_eq!(
            inline("__a__ snake__case"),
            [strong("a"), plain(" snake__case")]
        );
    }

    #[test]
    fn a_heading_needs_its_space_and_a_rule_its_three_marks() {
        assert_eq!(heading("## Two ##"), Some((2, "Two")));
        assert_eq!(heading("#hashtag"), None);
        assert_eq!(heading("####### seven"), None);
        assert!(is_rule("* * *"));
        assert!(!is_rule("--"));
        assert!(!is_rule("-*-"));
    }

    #[test]
    fn every_block_draws_without_a_window() {
        let blocks = parse(
            "# H\n\npara with **strong** and [a link](x)\n\n- item\n1. one\n\n> quote\n\n---\n```\ncode\n```",
        );
        let ctx = egui::Context::default();

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| draw(ui, &blocks, 3));
        // No renderer takes the frame's textures; egui wants that said.
        output.textures_delta.clear();

        assert!(!output.shapes.is_empty());
    }
}
