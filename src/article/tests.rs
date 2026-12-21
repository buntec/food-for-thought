use super::*;
use scraper::{Html, Selector};

fn clean(input: &str) -> String {
    sanitize(
        input,
        Some(&Url::parse("https://journal.test/posts/day/").unwrap()),
        &|_| false,
    )
}

#[test]
fn images_cannot_reach_the_local_network() {
    let http = HttpClient::with_local_hosts(&["photos.lan".into()])
        .unwrap()
        .trusting_url("http://blog.home/feed");
    let html = sanitize(
        "<img src='http://192.168.1.1/reboot'><img srcset='//localhost:8003/api/events 2x'>\
         <img data-src='http://[::1]/'><img src='http://router/'><img src='http://0x7f.1/'>\
         <img src='/a.png'><img src='http://photos.lan/b.png'><img src='https://example.org/c.png'>",
        Some(&Url::parse("http://blog.home/posts/").unwrap()),
        &|host| http.refuses(host),
    );
    let page = Html::parse_fragment(&html);
    let images = Selector::parse("img").unwrap();
    let found: Vec<_> = page
        .select(&images)
        .map(|img| img.attr("src").unwrap())
        .collect();
    assert_eq!(
        found,
        [
            "http://blog.home/a.png",
            "http://photos.lan/b.png",
            "https://example.org/c.png"
        ]
    );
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
                        "src" | "href" | "title" | "loading" | "referrerpolicy" | "target" | "rel"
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
    ] {
        assert_eq!(clean(&format!("<img src=/track {attr}>")), "", "{attr}");
    }
    assert!(clean("<img width='100%' height=240 src='photo'>").contains("photo"));
}

#[test]
fn selects_one_safe_photo_and_keeps_bounded_dimensions() {
    for input in [
        "<img class=lazy src='data:image/gif;base64,abc' data-src=photo.jpg><noscript><img src=photo.jpg></noscript>",
        "<picture><img srcset='photo.jpg 1x, large.jpg 2x'></picture>",
        "<img srcset='javascript:bad 1x, photo.jpg 2x' data-src=wrong>",
        "<img data-srcset='data:image/png;base64,abc 1x, photo.jpg 2x'>",
        "<img src='photo.jpg' style='opacity:0'>",
        "<img src='photo.jpg' style='height:0; padding-bottom:56%'>",
    ] {
        assert_eq!(clean(input), clean("<img src=photo.jpg>"), "{input}");
    }
    assert_eq!(
        clean("<img srcset='javascript:alert(1) 1x, data:image/png,abc 2x' data-src=mailto:x>"),
        ""
    );
    assert_eq!(clean("<img width=1 data-srcset='photo.jpg 1x'>"), "");
    let img = clean("<img width=64 height=32 src=emoji>");
    assert!(img.contains("width=\"64\" height=\"32\""));
    assert_eq!(
        clean("<img width=4097 height=50% src=x>"),
        clean("<img src=x>")
    );
}

#[test]
fn hidden_subtrees_do_not_leak_text_or_images() {
    assert_eq!(
        clean(
            "<div style='DISPLAY: none !important'><img src=track>preheader</div><aside hidden><b>secret</b></aside>visible"
        ),
        "visible"
    );
}

#[test]
fn replaces_players_with_protected_links() {
    let html = clean(
        r#"<figure><iframe src="//player.test/talk"></iframe><figcaption>Talk</figcaption></figure>
        <audio src="show.mp3" autoplay></audio>
        <video src="javascript:bad"><source src="data:,bad"><source src="/film"><a href="/get">Download</a></video>
        <iframe hidden src="/tracking"></iframe><iframe height="1" src="/pixel"></iframe>
        <iframe src="mailto:x"></iframe>"#,
    );
    let doc = Html::parse_fragment(&html);
    let links = doc
        .select(&Selector::parse("a").unwrap())
        .map(|el| {
            assert_eq!(el.attr("target"), Some("_blank"));
            assert_eq!(el.attr("rel"), Some("noopener noreferrer"));
            el.attr("href").unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        links,
        [
            "https://player.test/talk",
            "https://journal.test/posts/day/show.mp3",
            "https://journal.test/film",
            "https://journal.test/get"
        ]
    );
    assert!(
        doc.select(&Selector::parse("iframe,video,audio,source").unwrap())
            .next()
            .is_none()
    );
}

#[test]
fn preserves_semantics_without_controls_or_foreign_markup() {
    assert_eq!(
        clean(
            "<form><input><main dir=RTL lang=ar><bdo dir=ltr>x</bdo></main><center>One</center><address>Two</address><button>Go</button></form>"
        ),
        r#"<div dir="rtl" lang="ar"><bdo dir="ltr">x</bdo></div><div>One</div><div>Two</div>"#
    );
    assert_eq!(
        clean("<details><summary>Answer</summary><tt>42</tt><strike>41</strike></details>"),
        "<details><summary>Answer</summary><code>42</code><s>41</s></details>"
    );
    assert_eq!(
        clean("<ol reversed type=I><li value=4 dir=bad lang='a b'>four</li></ol>"),
        r#"<ol reversed type="I"><li value="4">four</li></ol>"#
    );
    assert_eq!(
        clean(
            "<math alttext='&lt;img src=x&gt;'><mi>ignored</mi></math><math><mi>x</mi><mo>&lt;</mo><mn>2</mn></math>"
        ),
        "&lt;img src=x&gt;x&lt;2"
    );
    assert_eq!(clean("<pre>\n\nfirst</pre>"), "<pre>\n\nfirst</pre>");
}

#[test]
fn mailto_only_for_explicit_anchors() {
    assert_eq!(
        clean("<a href='mailto:editor@journal.test'>Write</a><img src=mailto:x>"),
        r#"<a href="mailto:editor@journal.test" target="_blank" rel="noopener noreferrer">Write</a>"#
    );
    assert!(web_url("mailto:x", None).is_none());
}

#[test]
fn math_text_omits_invisible_contents() {
    let html = clean(
        "<math><mi>x</mi><mrow hidden><mi>private</mi></mrow><mtext><script>secret()</script></mtext><mo>+</mo><mn>2</mn><annotation encoding='application/x-tex'>x+2</annotation></math>",
    );
    assert_eq!(html, "x+2");
}

#[test]
fn media_inside_link_preserves_link_boundaries() {
    let html = clean("<a href='/watch'>Before<video src='/clip'></video>After</a>");
    let doc = Html::parse_fragment(&html);
    assert_eq!(doc.select(&Selector::parse("a").unwrap()).count(), 1);
    let a = doc.select(&Selector::parse("a").unwrap()).next().unwrap();
    assert_eq!(a.text().collect::<String>(), "Before[Video]After");
    assert_eq!(a.attr("href"), Some("https://journal.test/watch"));
}

#[test]
fn preserves_expanded_disclosures() {
    assert_eq!(
        clean("<details open name=other><summary>Guide</summary>Read</details>"),
        "<details open><summary>Guide</summary>Read</details>"
    );
}

#[test]
fn control_characters_become_spaces() {
    // HTML reads &#x9b; as windows-1252, a raw U+009B stays a control.
    let html =
        clean("<p title='a&#27;b'>first&#27;next&#x9b;\u{9b}&#13;x\u{7}</p><pre>a\n\tb</pre>");
    assert_eq!(
        html,
        "<p title=\"a b\">first next›  x </p><pre>a\n\tb</pre>"
    );
}
