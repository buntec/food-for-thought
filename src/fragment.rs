//! Bound work during HTML5 tree construction. Misnested formatting can
//! reconstruct the entire active formatting list for each paragraph.
use ego_tree::NodeId;
use html5ever::{
    QualName, local_name, ns, parse_fragment, tendril::TendrilSink, tree_builder::Tracer,
};
use scraper::{Html, HtmlTreeSink, node::Element};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

const MAX_HANDLES: usize = 192;
const MAX_NODES: usize = 40_000;

#[derive(Default)]
struct Handles(Cell<usize>);

impl Tracer for Handles {
    type Handle = NodeId;
    fn trace_handle(&self, _: &NodeId) {
        self.0.set(self.0.get() + 1);
    }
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
    let mut nodes = 0;
    let mut attr_bytes = 0;
    while !input.is_empty() {
        // At most 22 more start tags per check, including a partial tag
        // carried over from the preceding chunk.
        let (chunk, rest) = input.split_at(input.floor_char_boundary(64));
        input = rest;
        parser.process(chunk.into());
        let builder = &parser.tokenizer.sink;
        // Counts open elements AND active formatting entries, even those
        // no longer on the stack but eligible for reconstruction.
        let handles = Handles::default();
        builder.trace_handles(&handles);
        let mut doc = builder.sink.0.borrow_mut();
        doc.errors.clear();
        let count = doc.tree.nodes().len();
        // Charge cloned attributes too, including many short attributes.
        for element in doc
            .tree
            .values()
            .rev()
            .take(count - nodes)
            .filter_map(|n| n.as_element())
        {
            for (name, value) in element.attrs() {
                attr_bytes += 64 + name.len() + value.len();
            }
        }
        nodes = count;
        if handles.0.get() >= MAX_HANDLES
            || nodes >= MAX_NODES
            || attr_bytes >= 8 * 1024 * 1024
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
