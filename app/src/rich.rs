//! The Markdown Claude's chat answers use, drawn with egui: headings, bullets
//! and numbered lists, bold, inline code, links, and blocks of text meant to be
//! pasted somewhere. Anything else shows as written.

use crate::theme::{self, BATON_TEXT, LINE, MUTED, RAISED, SELECTED, TEXT};
use eframe::egui::{self, RichText};

/// How long a copy button says it worked.
const COPIED_SECS: f64 = 1.5;
const BUTTON: egui::Vec2 = egui::vec2(48.0, 24.0);
const FENCE: &str = "```";

#[derive(Clone, PartialEq, Debug)]
enum Style {
    Plain,
    Bold,
    Code,
    /// With the address it opens.
    Link(String),
}

type Span = (String, Style);

#[derive(PartialEq, Debug)]
enum Block<'a> {
    Gap,
    Heading(&'a str),
    /// The mark ("•", "2."), how deep it is, and the text.
    Item(String, usize, &'a str),
    Text(&'a str),
    /// Text to paste elsewhere: a fenced block, or a quote.
    Copyable(String),
}

pub fn show(ui: &mut egui::Ui, text: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        // Rows as tall as their text, or a list's mark sits above it.
        ui.spacing_mut().interact_size.y = 0.0;
        for (i, block) in blocks(text).into_iter().enumerate() {
            draw(ui, i, block);
        }
    });
}

/// A small button that copies `text` and says so for a moment.
pub fn copy_button(ui: &mut egui::Ui, salt: impl egui::AsIdSalt, text: &str) {
    let id = ui.make_persistent_id(salt);
    let now = ui.input(|i| i.time);
    let copied = ui
        .data(|d| d.get_temp::<f64>(id))
        .is_some_and(|at| now - at < COPIED_SECS);
    let label = if copied { "Copied" } else { "Copy" };
    let label = RichText::new(label).small().color(MUTED());
    if ui
        .add(egui::Button::new(label).fill(SELECTED()).min_size(BUTTON))
        .clicked()
    {
        ui.ctx().copy_text(text.to_string());
        ui.data_mut(|d| d.insert_temp(id, now));
        let again = std::time::Duration::from_secs_f64(COPIED_SECS);
        ui.ctx().request_repaint_after(again);
    }
}

fn draw(ui: &mut egui::Ui, i: usize, block: Block) {
    match block {
        Block::Gap => {
            ui.add_space(4.0);
        }
        Block::Heading(t) => {
            ui.add_space(4.0);
            line(ui, t, true);
        }
        Block::Text(t) => line(ui, t, false),
        Block::Item(mark, depth, t) => {
            ui.horizontal_top(|ui| {
                ui.add_space(depth as f32 * 16.0);
                ui.label(RichText::new(mark).color(MUTED()));
                // Its own column, so the next lines align with the first.
                ui.vertical(|ui| line(ui, t, false));
            });
        }
        Block::Copyable(t) => {
            egui::Frame::new()
                .fill(RAISED())
                .stroke(egui::Stroke::new(1.0, LINE()))
                .corner_radius(theme::R_CARD)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&t).color(TEXT())).wrap());
                    copy_button(ui, ("copy-block", i), &t);
                });
        }
    }
}

/// One line of text, wrapped, with each link as a widget of its own.
pub fn line(ui: &mut egui::Ui, text: &str, title: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (text, style) in spans(text) {
            let rich = RichText::new(&text).color(TEXT());
            match style {
                Style::Link(url) => link(ui, &text, &url),
                Style::Code => {
                    let code = rich.font(egui::FontId::monospace(13.0));
                    ui.label(code.color(BATON_TEXT()).background_color(SELECTED()));
                }
                Style::Bold => {
                    ui.label(rich.font(theme::title(14.0)));
                }
                Style::Plain if title => {
                    ui.label(rich.font(theme::title(15.0)));
                }
                Style::Plain => {
                    ui.label(rich);
                }
            }
        }
    });
}

/// The address shows under the pointer: the text is what some agent wrote.
fn link(ui: &mut egui::Ui, text: &str, url: &str) {
    let shown = RichText::new(text).color(BATON_TEXT()).underline();
    let resp = ui
        .add(egui::Label::new(shown).sense(egui::Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(url);
    // As in the terminal: a click offers what to do, Ctrl+click opens at once.
    if resp.clicked() && ui.input(|i| i.modifiers.command) {
        crate::open_path(url);
        return;
    }
    // One menu for both buttons: two on one widget close each other.
    let asked = resp.clicked() || resp.secondary_clicked();
    egui::Popup::menu(&resp)
        .open_memory(asked.then_some(egui::SetOpenCommand::Toggle))
        .show(|ui| link_menu(ui, url));
}

fn link_menu(ui: &mut egui::Ui, url: &str) {
    if ui.button("Copy link").clicked() {
        ui.ctx().copy_text(url.to_string());
        ui.close();
    }
    if ui.button("Open in browser").clicked() {
        crate::open_path(url);
        ui.close();
    }
}

fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        let body = raw.trim_start();
        if body.starts_with(FENCE) {
            let inside: Vec<&str> = lines
                .by_ref()
                .take_while(|l| !l.trim_start().starts_with(FENCE))
                .collect();
            out.push(Block::Copyable(inside.join("\n")));
        } else if let Some(first) = quoted(body) {
            let mut inside = vec![first];
            while let Some(next) = lines.peek().and_then(|l| quoted(l.trim_start())) {
                inside.push(next);
                lines.next();
            }
            out.push(Block::Copyable(inside.join("\n")));
        } else {
            out.push(simple(body, raw.len() - body.len()));
        }
    }
    out
}

fn quoted(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn simple(body: &str, indent: usize) -> Block<'_> {
    if body.is_empty() {
        return Block::Gap;
    }
    if let Some(title) = heading(body) {
        return Block::Heading(title);
    }
    let depth = (indent / 2).min(4);
    let bullet = ["- ", "* ", "• "].iter().find_map(|m| body.strip_prefix(m));
    if let Some(item) = bullet {
        return Block::Item("•".into(), depth, item);
    }
    if let Some((mark, item)) = numbered(body) {
        return Block::Item(format!("{mark}."), depth, item);
    }
    Block::Text(body)
}

fn heading(line: &str) -> Option<&str> {
    let title = line.trim_start_matches('#');
    let level = line.len() - title.len();
    title.strip_prefix(' ').filter(|_| (1..=6).contains(&level))
}

/// "2. text" as ("2", "text"); "2026. A year" is not an item.
fn numbered(line: &str) -> Option<(&str, &str)> {
    let (mark, item) = line.split_once(". ")?;
    let digits = (1..=2).contains(&mark.len()) && mark.chars().all(|c| c.is_ascii_digit());
    digits.then_some((mark, item))
}

/// A line as it reads, without its marks and addresses.
pub fn plain(line: &str) -> String {
    spans(line).into_iter().map(|(text, _)| text).collect()
}

/// Splits a line at its links, `**` pairs and backtick pairs. A mark without
/// its pair is text.
fn spans(line: &str) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let found = [pair(rest, "`"), pair(rest, "**"), titled(rest), bare(rest)]
            .into_iter()
            .flatten()
            .min_by_key(|f| f.start);
        let Some(f) = found else {
            out.push((rest.to_string(), Style::Plain));
            break;
        };
        if f.start > 0 {
            out.push((rest[..f.start].to_string(), Style::Plain));
        }
        out.extend(f.spans);
        rest = &rest[f.end..];
    }
    out
}

struct Found {
    start: usize,
    end: usize,
    spans: Vec<Span>,
}

fn pair(text: &str, mark: &str) -> Option<Found> {
    let start = text.find(mark)?;
    let from = start + mark.len();
    let len = text[from..].find(mark).filter(|n| *n > 0)?;
    let inner = &text[from..from + len];
    let spans = if mark == "`" {
        vec![(inner.to_string(), Style::Code)]
    } else {
        // A link or code inside bold keeps being one.
        let bold = |(t, s)| (t, if s == Style::Plain { Style::Bold } else { s });
        spans(inner).into_iter().map(bold).collect()
    };
    Some(Found {
        start,
        end: from + len + mark.len(),
        spans,
    })
}

fn is_web(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.contains(char::is_whitespace))
}

/// `[text](https://…)`. Other schemes stay as text: a click must not run one.
fn titled(text: &str) -> Option<Found> {
    let mut from = 0;
    while let Some(at) = text[from..].find("](") {
        let middle = from + at;
        let start = text[..middle].rfind('[');
        let url_at = middle + 2;
        let len = text[url_at..].find(')');
        if let (Some(start), Some(len)) = (start, len) {
            let url = &text[url_at..url_at + len];
            let name = text[start + 1..middle].replace(['*', '`'], "");
            if is_web(url) && !name.trim().is_empty() {
                return Some(Found {
                    start,
                    end: url_at + len + 1,
                    spans: vec![(name, Style::Link(url.to_string()))],
                });
            }
        }
        from = url_at;
    }
    None
}

/// An address on its own, without the punctuation of the sentence around it.
fn bare(text: &str) -> Option<Found> {
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|s| text.find(s))
        .min()?;
    let tail = &text[start..];
    let end = tail
        .find(|c: char| c.is_whitespace() || "<>\"`*|".contains(c))
        .unwrap_or(tail.len());
    let mut url = tail[..end].trim_end_matches(|c| ".,;:!?'»”".contains(c));
    if !url.contains('(') {
        url = url.trim_end_matches(')');
    }
    is_web(url).then(|| Found {
        start,
        end: start + url.len(),
        spans: vec![(url.to_string(), Style::Link(url.to_string()))],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Span {
        (t.into(), Style::Plain)
    }

    #[test]
    fn a_plain_line_keeps_only_what_reads() {
        let line = "Approve [pipeline #17](https://x.org/17) of **api**";
        assert_eq!(plain(line), "Approve pipeline #17 of api");
    }

    fn to(t: &str, url: &str) -> Span {
        (t.into(), Style::Link(url.into()))
    }

    #[test]
    fn marks_become_styles_and_unpaired_ones_stay() {
        assert_eq!(
            spans("the **api** uses `cargo`, 2 ** 3"),
            [
                text("the "),
                ("api".into(), Style::Bold),
                text(" uses "),
                ("cargo".into(), Style::Code),
                text(", 2 ** 3")
            ]
        );
        assert_eq!(spans("a ` b **"), [text("a ` b **")]);
    }

    #[test]
    fn links_open_the_web_and_nothing_else() {
        let u = "https://x.org/results/17";
        assert_eq!(
            spans(&format!("see [pipeline #17]({u}), paused")),
            [text("see "), to("pipeline #17", u), text(", paused")]
        );
        assert_eq!(spans(&format!("({u}).")), [text("("), to(u, u), text(").")]);
        assert_eq!(
            spans(&format!("**[PR #9]({u}) ready**")),
            [to("PR #9", u), (" ready".into(), Style::Bold)]
        );
        // An address inside code is code, and is not opened.
        assert_eq!(
            spans(&format!("`curl {u}`")),
            [(format!("curl {u}"), Style::Code)]
        );
        for t in [
            "[a](file:///etc/passwd)",
            "[a](javascript:x)",
            "x[0](y)",
            "https://",
        ] {
            assert_eq!(spans(t), [text(t)], "{t}");
        }
    }

    #[test]
    fn lines_become_blocks() {
        let text = "## Today\n- one\n  - two\n1. first\n2026. A year\n\n> send\n> this\nthen\n```\ncargo test\n\n```\nend";
        assert_eq!(
            blocks(text),
            [
                Block::Heading("Today"),
                Block::Item("•".into(), 0, "one"),
                Block::Item("•".into(), 1, "two"),
                Block::Item("1.".into(), 0, "first"),
                Block::Text("2026. A year"),
                Block::Gap,
                Block::Copyable("send\nthis".into()),
                Block::Text("then"),
                Block::Copyable("cargo test\n".into()),
                Block::Text("end"),
            ]
        );
        // Still being written: the block is not closed yet.
        assert_eq!(blocks("```\nhalf"), [Block::Copyable("half".into())]);
        assert_eq!(heading("#4 is merged"), None);
    }
}
