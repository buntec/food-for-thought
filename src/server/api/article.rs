use super::*;
use ego_tree::iter::Edge;
use quick_xml::escape::escape;
use reqwest::Url;
use scraper::{Html, Node, node::Element};

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct EntryDetail {
    entry: entries::Entry,
    content_html: Option<String>,
}

pub(super) async fn detail(Extension(db): Db, Path(id): Path<i64>) -> Reply<EntryDetail> {
    let (entry, content, base) = db
        .read(move |db| {
            db.query_row(
                "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL,e.content,f.site_url,f.url
                 FROM entries e JOIN entry_state s ON s.entry_id=e.id
                 JOIN feeds f ON f.id=e.feed_id WHERE e.id=?",
                [id],
                |r| {
                    let entry = entries::entry(r)?;
                    let site: Option<String> = r.get(11)?;
                    let feed: String = r.get(12)?;
                    let base = [entry.url.as_deref(), site.as_deref(), Some(&feed)]
                        .into_iter().flatten().find_map(|s| web_url(s, None));
                    Ok((entry, r.get::<_, Option<String>>(10)?, base))
                },
            )
        })
        .await?;
    // Release the reader before parsing publisher HTML.
    let content_html = if let Some(html) = content {
        Some(
            tokio::task::spawn_blocking(move || sanitize(&html, base.as_ref()))
                .await
                .map_err(|err| {
                    tracing::error!(%err, "article worker failed");
                    Code::Internal
                })?,
        )
    } else {
        None
    };
    Ok(Json(EntryDetail {
        entry,
        content_html,
    }))
}

pub(super) fn web_url(value: &str, base: Option<&Url>) -> Option<Url> {
    if value.trim().is_empty() {
        return None;
    }
    let url = Url::options().base_url(base).parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn attribute(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    out.push_str(&escape(value));
    out.push('"');
}

fn tracking_pixel(img: &Element) -> bool {
    if img.attr("hidden").is_some() {
        return true;
    }
    let tiny = |s: &str| {
        let s = s.trim();
        s.trim_end_matches(['p', 'P', 'x', 'X'])
            .trim()
            .parse::<f64>()
            .is_ok_and(|n| n <= 1.)
    };
    ["width", "height"]
        .iter()
        .any(|k| img.attr(k).is_some_and(tiny))
        || img.attr("style").is_some_and(|style| {
            style.split(';').any(|decl| {
                let Some((key, value)) = decl.split_once(':') else {
                    return false;
                };
                let value = value.split('!').next().unwrap_or_default().trim();
                match key.trim().to_ascii_lowercase().as_str() {
                    "width" | "height" | "max-width" | "max-height" => tiny(value),
                    "display" => value.eq_ignore_ascii_case("none"),
                    "visibility" => value.eq_ignore_ascii_case("hidden"),
                    "opacity" => value.parse::<f64>() == Ok(0.),
                    _ => false,
                }
            })
        })
}

// Build a new fragment from HTML5 tokens. Only fixed HTML names and escaped
// text/quoted values reach the output, even for malformed or foreign markup.
fn sanitize(html: &str, base: Option<&Url>) -> String {
    let doc = Html::parse_fragment(html);
    let mut out = String::new();
    let mut skip = None;
    for edge in doc.tree.root().traverse() {
        // A long base repeated by many short relative URLs can amplify a
        // small feed. Stop at a token boundary and let the browser close tags.
        if out.len() >= 16 * 1024 * 1024 {
            break;
        }
        let (node, open) = match edge {
            Edge::Open(n) => (n, true),
            Edge::Close(n) => (n, false),
        };
        if let Some(id) = skip {
            if !open && node.id() == id {
                skip = None;
            }
            continue;
        }
        let element = match node.value() {
            Node::Text(t) if open => {
                out.push_str(&escape(&**t));
                continue;
            }
            Node::Element(e) => e,
            _ => continue,
        };
        let name = element.name();
        if &*element.name.ns != "http://www.w3.org/1999/xhtml"
            || matches!(
                name,
                "script"
                    | "style"
                    | "template"
                    | "noscript"
                    | "iframe"
                    | "object"
                    | "form"
                    | "button"
                    | "textarea"
                    | "select"
                    | "video"
                    | "audio"
                    | "canvas"
            )
        {
            skip = Some(node.id());
            continue;
        }
        match name {
            "a" | "abbr" | "article" | "aside" | "b" | "bdi" | "bdo" | "blockquote" | "br"
            | "caption" | "cite" | "code" | "dd" | "del" | "dfn" | "div" | "dl" | "dt" | "em"
            | "figcaption" | "figure" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "header" | "hr" | "i" | "img" | "ins" | "kbd" | "li" | "mark" | "ol" | "p"
            | "pre" | "q" | "rp" | "rt" | "ruby" | "s" | "samp" | "section" | "small" | "span"
            | "strong" | "sub" | "sup" | "table" | "tbody" | "td" | "tfoot" | "th" | "thead"
            | "time" | "tr" | "u" | "ul" | "var" | "wbr" => (),
            _ => continue, // unwrap other containers
        }
        if !open {
            if !matches!(name, "img" | "br" | "hr" | "wbr") {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            continue;
        }
        let attr = |key| element.attr(key);
        let url = |key| attr(key).and_then(|v| web_url(v, base));
        if name == "img" {
            if tracking_pixel(element) {
                continue;
            }
            let Some(src) = url("src") else { continue };
            out.push_str("<img loading=\"lazy\" referrerpolicy=\"no-referrer\"");
            attribute(&mut out, "src", src.as_str());
            if let Some(alt) = attr("alt") {
                attribute(&mut out, "alt", alt);
            }
        } else {
            out.push('<');
            out.push_str(name);
        }
        if let Some(title) = attr("title") {
            attribute(&mut out, "title", title);
        }
        match name {
            "a" => {
                if let Some(href) = url("href") {
                    attribute(&mut out, "href", href.as_str());
                    out.push_str(" target=\"_blank\" rel=\"noopener noreferrer\"");
                }
            }
            "td" | "th" => {
                for key in ["colspan", "rowspan"] {
                    if let Some(n) = attr(key)
                        .and_then(|v| v.parse::<u16>().ok())
                        .filter(|n| (1..=100).contains(n))
                    {
                        attribute(&mut out, key, &n.to_string());
                    }
                }
            }
            "ol" => {
                if let Some(start) = attr("start").and_then(|v| v.parse::<i32>().ok()) {
                    attribute(&mut out, "start", &start.to_string());
                }
            }
            _ => (),
        }
        out.push('>');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use scraper::Selector;

    fn clean(input: &str) -> String {
        sanitize(
            input,
            Some(&Url::parse("https://journal.test/posts/day/").unwrap()),
        )
    }

    #[test]
    fn preserves_article_structure_and_escapes_values() {
        let article = clean(
            r#"<article><h2>December &amp; January</h2>
            <figure><picture><source srcset="bad"><img src="../snow.jpg" alt="&quot; onerror=&quot;a"></picture>
            <figcaption>View from <a href="//maps.test/?a=1&amp;b=2" rel=opener target=_self>above</a></figcaption></figure>
            <table><thead><tr><th colspan="2">Snowfall</th></tr></thead>
            <tbody><tr><td>Monday</td><td>5 cm</td></tr></tbody></table>
            <pre><code>if a &lt; b { print(&quot;☃&quot;) }</code></pre>
            <ol start="3"><li><em>Next</em></li></ol></article>"#,
        );
        let doc = Html::parse_fragment(&article);
        let select = |s| doc.select(&Selector::parse(s).unwrap()).next().unwrap();
        let image = select("article figure img");
        assert_eq!(
            image.attr("src"),
            Some("https://journal.test/posts/snow.jpg")
        );
        assert_eq!(image.attr("alt"), Some("\" onerror=\"a"));
        assert_eq!(image.attr("onerror"), None);
        let link = select("figcaption a");
        assert_eq!(link.attr("href"), Some("https://maps.test/?a=1&b=2"));
        assert_eq!(link.attr("target"), Some("_blank"));
        assert_eq!(link.attr("rel"), Some("noopener noreferrer"));
        assert_eq!(select("table th").attr("colspan"), Some("2"));
        assert_eq!(
            select("pre code").text().collect::<String>(),
            "if a < b { print(\"☃\") }"
        );
        assert_eq!(select("ol[start='3'] li em").inner_html(), "Next");
        assert_eq!(clean(&article), article);
    }

    #[test]
    fn hostile_fragments_stay_inert_when_reparsed() {
        for input in [
            r#"<ScRiPt src="/attack"></script><style>*{position:fixed}</style>"#,
            r#"<iframe srcdoc="<script>alert(1)</script>"></iframe><object data=x><embed src=x></object>"#,
            r#"<video autoplay src=x></video><audio controls src=x></audio>"#,
            r#"<form action="/api/login"><input autofocus onfocus=x><button formaction=x>Go</button></form>"#,
            r#"<svg onload=alert(1)><foreignObject><script>x</script></foreignObject></svg>"#,
            r#"<math><mtext><table><mglyph><style><!--</style><img title="--><img src=x onerror=alert(1)>">"#,
            r#"<noscript><p title="</noscript><img src=x onerror=alert(1)>">"#,
            r#"<meta http-equiv=refresh content="0;url=javascript:x"><link rel=stylesheet href=x>"#,
            r#"<div id=app class=modal popover style="position:fixed;inset:0" onclick=x contenteditable>x</div>"#,
            r#"<img src=x srcset="javascript:x 2x" onerror=x name=location usemap="#,
            r#"<a href=/ok ping=/track download name=x onmouseover=x target=evil rel=opener>link</a>"#,
        ] {
            let output = clean(input);
            let doc = Html::parse_fragment(&output);
            for el in doc.select(&Selector::parse("*").unwrap()) {
                assert!(
                    matches!(
                        el.value().name(),
                        "html" | "p" | "div" | "table" | "img" | "a"
                    ),
                    "{output}"
                );
                for (key, _) in el.value().attrs() {
                    assert!(
                        matches!(
                            key,
                            "src"
                                | "href"
                                | "title"
                                | "loading"
                                | "referrerpolicy"
                                | "target"
                                | "rel"
                        ),
                        "{output}"
                    );
                }
            }
        }
        for url in [
            "JaVaScRiPt:alert(1)",
            "jav&#x09;ascript:1",
            "&#13;javascript&colon;1",
            "data:text/html,attack",
            "vbscript:1",
            "file:///etc/passwd",
            "blob:https://example.org/x",
            "//user:password@host/x",
            "https://user@host",
            "https://[",
            "",
        ] {
            assert_eq!(
                clean(&format!("<a href='{url}'>text</a><img src='{url}'>")),
                "<a>text</a>",
                "{url}"
            );
        }
    }

    #[test]
    fn drops_hidden_and_tiny_images() {
        for attr in [
            "width=1 height=1",
            "height=0",
            "hidden",
            "width=01px",
            "style='WIDTH: 1PX !important'",
            "style='display:none'",
            "style='visibility: hidden'",
            "style='opacity:0'",
        ] {
            assert_eq!(clean(&format!("<img src=/track {attr}>")), "", "{attr}");
        }
        assert!(clean("<img width='100%' height=240 src='photo'>").contains("photo"));
    }
}
