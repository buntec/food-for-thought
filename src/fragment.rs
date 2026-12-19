//! Bound work during HTML5 tree construction. Misnested formatting can
//! reconstruct the entire active formatting list for each paragraph.
use ego_tree::NodeId;
use html5ever::{
    QualName, local_name, ns, parse_fragment,
    tendril::TendrilSink,
    tree_builder::{Tracer, TreeBuilder},
};
use scraper::{Html, HtmlTreeSink, node::Element};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

const MAX_HANDLES: usize = 192;
const MAX_NODES: usize = 40_000;

#[derive(Default)]
struct Handles(RefCell<Vec<NodeId>>);

impl Tracer for Handles {
    type Handle = NodeId;
    fn trace_handle(&self, node: &NodeId) {
        self.0.borrow_mut().push(*node);
    }
}

/// What a parser holds so far, including the elements that repairs copied.
#[derive(Default)]
pub(crate) struct Usage {
    /// Open elements AND active formatting entries, even those no longer on
    /// the stack but eligible for reconstruction.
    pub handles: usize,
    pub nodes: usize,
    /// Cost in bytes of all attributes, also of many short ones.
    pub attributes: usize,
    /// The part that a single tag can copy again.
    formatting: usize,
}

fn attribute_bytes(element: &Element) -> usize {
    let attrs = element.attrs();
    attrs.map(|(name, v)| 64 + name.len() + v.len()).sum()
}

impl Usage {
    pub fn update(&mut self, builder: &TreeBuilder<NodeId, HtmlTreeSink>) {
        let handles = Handles::default();
        builder.trace_handles(&handles);
        let handles = handles.0.into_inner();
        let mut doc = builder.sink.0.borrow_mut();
        doc.errors.clear();
        let count = doc.tree.nodes().len();
        let added = doc.tree.values().rev().take(count - self.nodes);
        self.attributes += added
            .filter_map(|node| node.as_element())
            .map(attribute_bytes)
            .sum::<usize>();
        self.nodes = count;
        self.handles = handles.len();
        self.formatting = handles
            .into_iter()
            .filter_map(|id| doc.tree.get(id)?.value().as_element())
            .filter(|element| is_formatting(element.name()))
            .map(attribute_bytes)
            .sum();
    }

    /// How much input to parse before the next check. Nearly every tag can copy
    /// all active formatting, so go slowly while its attributes are large.
    pub fn chunk<'a>(&self, input: &'a str, most: usize) -> (&'a str, &'a str) {
        const USUAL: usize = 16 * 1024;
        let size = (most * USUAL / self.formatting.max(USUAL)).max(4);
        input.split_at(input.floor_char_boundary(size))
    }
}

/// The elements that the parser opens again after misnested tags.
fn is_formatting(name: &str) -> bool {
    matches!(
        name,
        "a" | "b"
            | "big"
            | "code"
            | "em"
            | "font"
            | "i"
            | "nobr"
            | "s"
            | "small"
            | "strike"
            | "strong"
            | "tt"
            | "u"
    )
}

pub(super) fn fragment(mut input: &str) -> Html {
    let mut parser = parse_fragment(
        HtmlTreeSink::new(Html::new_fragment()),
        Default::default(),
        QualName::new(None, ns!(html), local_name!("body")),
        vec![],
        false,
    );
    let start = Instant::now();
    let mut usage = Usage::default();
    while !input.is_empty() {
        // At most 22 more start tags per check, including a partial tag
        // carried over from the preceding chunk.
        let (chunk, rest) = usage.chunk(input, 64);
        input = rest;
        parser.process(chunk.into());
        usage.update(&parser.tokenizer.sink);
        if usage.handles >= MAX_HANDLES
            || usage.nodes >= MAX_NODES
            || usage.attributes >= 8 * 1024 * 1024
            || start.elapsed() >= Duration::from_secs(1)
        {
            break;
        }
    }
    parser.finish()
}

// Keep reader output and indexed article text consistent for subtrees
// whose contents should be discarded, even when they contain plain text.
pub(crate) fn discard_html(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "style"
            | "template"
            | "noscript"
            | "object"
            | "button"
            | "textarea"
            | "select"
            | "canvas"
            | "datalist"
    )
}

pub(crate) fn discard_math(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "style"
            | "template"
            | "noscript"
            | "annotation"
            | "annotation-xml"
            | "mphantom"
            | "svg"
    )
}

pub(crate) fn styles(element: &Element) -> impl Iterator<Item = (&str, &str)> {
    element
        .attr("style")
        .unwrap_or_default()
        .split(';')
        .filter_map(|decl| {
            let (key, value) = decl.split_once(':')?;
            Some((key.trim(), value.split('!').next()?.trim()))
        })
}

pub(crate) fn hidden(element: &Element) -> bool {
    element.attr("hidden").is_some()
        || styles(element).any(|(key, value)| {
            (key.eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
                || (key.eq_ignore_ascii_case("visibility") && value.eq_ignore_ascii_case("hidden"))
        })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_deep_and_reconstructed_trees() {
        let mut formatting = String::from("<p>");
        for i in 0..3000 {
            formatting.push_str(&format!("<b a={i}>"));
        }
        formatting.push_str(&"<p>x".repeat(3000));
        for input in [formatting, "<div>".repeat(80_000)] {
            assert!(fragment(&input).tree.nodes().len() < MAX_HANDLES + 32);
        }
        // Below the stack limit but enough reconstructions to hit the
        // node budget. Allow one chunk of 16 paragraphs to finish.
        let shallow = (0..80).map(|i| format!("<b a={i}>")).collect::<String>();
        let doc = fragment(&(shallow + &"<p>x".repeat(3000)));
        assert!(doc.tree.nodes().len() < MAX_NODES + 16 * MAX_HANDLES);
    }
}
