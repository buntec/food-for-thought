//! Plain text for a terminal, made from the sanitized fragment so that it
//! shows exactly what the reader shows.
use crate::fragment::fragment;
use ego_tree::iter::Edge;
use scraper::{ElementRef, Node};

/// Readable plain text of a fragment from [`super::Article::content_html`].
/// Blocks are separated by blank lines, headings start with `#`, list items
/// with `-` or their number, quotes with `>` and table cells are separated by
/// `|`. Links and images are numbered, as in `here[1]`, and listed at the end.
/// The text has no control characters other than line breaks and tabs in
/// preformatted text, and no trailing line break.
pub fn text(html: &str) -> String {
    let doc = fragment(html);
    let mut w = Writer::default();
    for edge in doc.tree.root().traverse() {
        let (node, open) = match edge {
            Edge::Open(n) => (n, true),
            Edge::Close(n) => (n, false),
        };
        let element = match node.value() {
            Node::Text(t) if open => {
                if w.pre > 0 {
                    w.preformatted(t);
                } else {
                    w.words(t);
                }
                continue;
            }
            Node::Element(e) => e,
            _ => continue,
        };
        let name = element.name();
        match (name, open) {
            (
                "p" | "div" | "section" | "article" | "aside" | "header" | "footer" | "figure"
                | "figcaption" | "details" | "summary" | "caption" | "dl" | "table",
                _,
            ) => w.block(),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => {
                w.block();
                let level = usize::from(name.as_bytes()[1] - b'0');
                w.write(&"#".repeat(level));
                w.space = true;
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => w.block(),
            ("pre", true) => {
                w.block();
                w.pre += 1;
            }
            ("pre", false) => {
                w.pre -= 1;
                w.block();
            }
            ("blockquote", true) => {
                w.block();
                w.prefix.push("> ".into());
            }
            ("blockquote", false) => {
                w.prefix.pop();
                w.block();
            }
            ("dt", _) => w.line(),
            ("dd", true) => {
                w.line();
                w.prefix.push("  ".into());
            }
            ("dd", false) => {
                w.prefix.pop();
                w.line();
            }
            ("ul" | "ol", true) => {
                w.list_break();
                let ordered = name == "ol";
                let reversed = ordered && element.attr("reversed").is_some();
                let items = || {
                    ElementRef::wrap(node).map_or(0, |list| {
                        list.child_elements()
                            .filter(|e| e.value().name() == "li")
                            .count() as i64
                    })
                };
                let start = element.attr("start").and_then(|s| s.parse().ok());
                w.lists.push(List {
                    ordered,
                    next: start.unwrap_or_else(|| if reversed { items() } else { 1 }),
                    step: if reversed { -1 } else { 1 },
                });
            }
            ("ul" | "ol", false) => {
                w.lists.pop();
                w.list_break();
            }
            ("li", true) => {
                // An item that starts with a nested list keeps its own marker.
                if w.marker.is_some() {
                    w.write("");
                }
                w.line();
                let marker = match w.lists.last_mut() {
                    Some(list) if list.ordered => {
                        let n = element
                            .attr("value")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(list.next);
                        list.next = n.saturating_add(list.step);
                        format!("{n}. ")
                    }
                    _ => "- ".into(),
                };
                w.prefix.push(" ".repeat(marker.chars().count()));
                w.marker = Some(marker);
            }
            ("li", false) => {
                w.prefix.pop();
                w.marker = None;
                w.line();
            }
            ("tr", true) => {
                w.line();
                w.cells.push(0);
            }
            ("tr", false) => {
                w.cells.pop();
                w.line();
            }
            ("td" | "th", true) => {
                if let Some(cells) = w.cells.last_mut() {
                    *cells += 1;
                    if *cells > 1 {
                        w.space = true;
                        w.write("|");
                        w.space = true;
                    }
                }
            }
            ("br", true) if !w.out.is_empty() => w.breaks = (w.breaks + 1).min(2),
            ("hr", true) => {
                w.block();
                w.write("---");
                w.block();
            }
            ("q", true) => w.write("“"),
            ("q", false) => w.append("”"),
            ("img", true) => {
                let alt = element.attr("alt").map(collapse).unwrap_or_default();
                if alt.is_empty() {
                    w.write("[Image]");
                } else {
                    w.write(&format!("[Image: {alt}]"));
                }
                if let Some(src) = element.attr("src") {
                    let n = w.link(src);
                    w.append(&format!("[{n}]"));
                }
            }
            ("a", true) => {
                let href = element.attr("href").map(str::to_owned);
                w.anchors.push(href.map(|href| (href, w.out.len())));
            }
            ("a", false) => {
                if let Some(Some((href, start))) = w.anchors.pop() {
                    let label = w.out[start.min(w.out.len())..].trim();
                    let plain = href.strip_prefix("mailto:").unwrap_or(&href);
                    if !label.is_empty() && label != href && label != plain {
                        let n = w.link(&href);
                        w.append(&format!("[{n}]"));
                    }
                }
            }
            _ => (),
        }
    }
    w.finish()
}

struct List {
    ordered: bool,
    next: i64,
    step: i64,
}

#[derive(Default)]
struct Writer {
    out: String,
    /// Line breaks to put before the next text: 1 ends a line, 2 a block.
    breaks: usize,
    /// How many prefixes the blank lines among those breaks keep: those of
    /// the quotes that were open on both sides.
    shared: Option<usize>,
    /// Whether the next words need a space before them.
    space: bool,
    /// What starts each line of the open quotes and list items.
    prefix: Vec<String>,
    /// The marker of a list item that has no text yet.
    marker: Option<String>,
    pre: usize,
    lists: Vec<List>,
    /// Cells so far in each open table row.
    cells: Vec<usize>,
    /// The open links, with where their text starts.
    anchors: Vec<Option<(String, usize)>>,
    links: Vec<String>,
}

impl Writer {
    fn block(&mut self) {
        self.break_lines(2);
    }

    fn line(&mut self) {
        self.break_lines(1);
    }

    fn break_lines(&mut self, n: usize) {
        if self.marker.is_none() {
            self.breaks = self.breaks.max(n);
            let depth = self.prefix.len();
            self.shared = Some(self.shared.map_or(depth, |d| d.min(depth)));
        }
    }

    /// Nested lists continue their item, others are blocks.
    fn list_break(&mut self) {
        if self.lists.is_empty() {
            self.block()
        } else if self.marker.is_none() {
            self.breaks = 1;
        }
    }

    /// Put text on the current line, after the pending breaks or space.
    fn write(&mut self, text: &str) {
        if self.out.is_empty() {
            self.breaks = 0;
            self.start_line();
        } else if self.breaks > 0 {
            // Blank lines inside quotes keep their markers.
            let shared = self.shared.unwrap_or(0).min(self.prefix.len());
            for _ in 1..self.breaks {
                self.out.push('\n');
                self.out
                    .extend(self.prefix[..shared].iter().map(String::as_str));
            }
            self.out.push('\n');
            self.start_line();
        } else if self.space {
            self.out.push(' ');
        }
        self.breaks = 0;
        self.shared = None;
        self.space = false;
        self.out.push_str(text);
    }

    /// Put text right after what came before, as a note marker or a closing quote.
    fn append(&mut self, text: &str) {
        if self.out.is_empty() {
            return self.write(text);
        }
        self.out.push_str(text);
    }

    fn start_line(&mut self) {
        let last = self.prefix.len().saturating_sub(1);
        match self.marker.take() {
            Some(marker) => {
                for prefix in &self.prefix[..last] {
                    self.out.push_str(prefix);
                }
                self.out.push_str(&marker);
            }
            None => self.out.extend(self.prefix.iter().map(String::as_str)),
        }
    }

    fn words(&mut self, text: &str) {
        for (i, word) in text.split(separator).enumerate() {
            if i > 0 {
                self.space = true;
            }
            if !word.is_empty() {
                self.write(word);
            }
        }
    }

    fn preformatted(&mut self, text: &str) {
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.write("");
                self.out.push('\n');
                self.out.extend(self.prefix.iter().map(String::as_str));
            }
            let line: String = line
                .chars()
                .map(|c| if c.is_control() && c != '\t' { ' ' } else { c })
                .collect();
            if !line.is_empty() {
                self.write(&line);
            }
        }
    }

    /// The number of a link in the list at the end.
    fn link(&mut self, url: &str) -> usize {
        let url: String = url.chars().filter(|c| !c.is_control()).collect();
        match self.links.iter().position(|u| *u == url) {
            Some(i) => i + 1,
            None => {
                self.links.push(url);
                self.links.len()
            }
        }
    }

    fn finish(self) -> String {
        let mut text = self
            .out
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        if !self.links.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            for (i, url) in self.links.iter().enumerate() {
                text.push_str(&format!("[{}] {url}\n", i + 1));
            }
        }
        text.truncate(text.trim_end().len());
        text
    }
}

/// HTML collapses ASCII white space. Other control characters must not reach
/// a terminal.
fn separator(c: char) -> bool {
    c.is_ascii_whitespace() || c.is_control()
}

fn collapse(text: &str) -> String {
    text.split(separator)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::text;

    #[test]
    fn blocks_lists_and_quotes() {
        let html = "<h2>Snow  in\n December</h2><p>First <b>bold</b> line<br>second line</p>\
            <ul><li>one</li><li><p>two</p><ul><li>nested</li></ul></li></ul>\
            <ol start=\"9\"><li>nine</li><li>ten<br>more</li></ol>\
            <blockquote><p>Quoted</p><p>twice</p></blockquote><hr>\
            <pre><code>fn main() {\n    go();\n}</code></pre><p>Said <q>hi</q>.</p>";
        assert_eq!(
            text(html),
            "## Snow in December\n\nFirst bold line\nsecond line\n\n\
             - one\n- two\n  - nested\n\n9. nine\n10. ten\n    more\n\n\
             > Quoted\n>\n> twice\n\n---\n\nfn main() {\n    go();\n}\n\nSaid “hi”."
        );
    }

    #[test]
    fn links_and_images_become_notes() {
        let html = "<p>See <a href=\"https://a.test/x\">the post</a> and \
            <a href=\"https://a.test/x\">again</a>, <a href=\"https://b.test/\">https://b.test/</a>, \
            <a href=\"mailto:me@c.test\">me@c.test</a>.</p>\
            <figure><img src=\"https://a.test/i.png\" alt=\"A\n cat\"><figcaption>Cat</figcaption></figure>\
            <p><a href=\"https://d.test/\"><img src=\"https://d.test/p.png\"></a></p>";
        assert_eq!(
            text(html),
            "See the post[1] and again[1], https://b.test/, me@c.test.\n\n\
             [Image: A cat][2]\n\nCat\n\n[Image][3][4]\n\n\
             [1] https://a.test/x\n[2] https://a.test/i.png\n[3] https://d.test/p.png\n[4] https://d.test/"
        );
    }

    #[test]
    fn tables_and_reversed_lists() {
        let html = "<table><tr><th>Day</th><th>Snow</th></tr><tr><td>Mon</td><td>5 cm</td></tr></table>\
            <ol reversed><li>b</li><li>a</li></ol><dl><dt>Term</dt><dd>Meaning</dd></dl>";
        assert_eq!(
            text(html),
            "Day | Snow\nMon | 5 cm\n\n2. b\n1. a\n\nTerm\n  Meaning"
        );
    }

    #[test]
    fn controls_never_reach_the_terminal() {
        let out = text("<p>a\u{1b}]0;x\u{7}b\u{9b}c</p><pre>d\u{1b}e\tf\r</pre>");
        assert_eq!(out, "a ]0;x b c\n\nd e\tf");
        assert!(
            !out.chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        );
        assert_eq!(text(""), "");
        assert_eq!(text("<p> </p>"), "");
    }
}
