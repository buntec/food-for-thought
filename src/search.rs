//! FTS5 indexing and ranked pages shared by the reader and CLI.
use crate::fragment::{discard_html, discard_math, fragment, hidden};
use ego_tree::iter::Edge;
use rusqlite::{Connection, Result, functions::FunctionFlags, params_from_iter, types::Value};
use serde::Serialize;

/// The text a reader of this untrusted HTML would see.
pub(crate) fn plain(html: &str) -> String {
    let doc = fragment(html);
    let mut text = String::new();
    let mut skip = None;
    for edge in doc.root_element().traverse() {
        let (n, open) = match edge {
            Edge::Open(n) => (n, true),
            Edge::Close(n) => (n, false),
        };
        if let Some(id) = skip {
            if !open && n.id() == id {
                skip = None
            }
            continue;
        }
        // Only inline formatting may split a word. Treat unfamiliar
        // elements as boundaries so adjacent blocks stay searchable.
        if let Some(el) = n.value().as_element() {
            if open
                && (hidden(el)
                    || discard_html(el.name())
                    || matches!(el.name(), "iframe" | "svg" | "head")
                    || (&*el.name.ns == "http://www.w3.org/1998/Math/MathML"
                        && discard_math(el.name())))
            {
                skip = Some(n.id());
            } else if !matches!(
                el.name(),
                "a" | "abbr"
                    | "acronym"
                    | "b"
                    | "bdi"
                    | "bdo"
                    | "big"
                    | "cite"
                    | "code"
                    | "data"
                    | "del"
                    | "dfn"
                    | "em"
                    | "font"
                    | "i"
                    | "ins"
                    | "kbd"
                    | "mark"
                    | "q"
                    | "ruby"
                    | "s"
                    | "samp"
                    | "small"
                    | "span"
                    | "strike"
                    | "strong"
                    | "sub"
                    | "sup"
                    | "time"
                    | "tt"
                    | "u"
                    | "var"
                    | "wbr"
            ) {
                text.push(' ');
            }
        } else if open && let Some(t) = n.value().as_text() {
            text.push_str(t)
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Give unicode61 character boundaries within unspaced scripts. A quoted
// sequence in MATCH then requires consecutive characters in the same column.
fn tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if matches!(c as u32,
            0x3040..=0x30ff | 0x3400..=0x9fff | 0xf900..=0xfaff |
            0x20000..=0x323af | 0xac00..=0xd7af | 0xe00..=0xe7f
        ) {
            out.push('\u{200b}');
            out.push(c);
            out.push('\u{200b}');
        } else if c.is_control() {
            out.push(' ')
        } else {
            out.push(c)
        }
    }
    out
}

pub(crate) fn register(db: &Connection) -> Result<()> {
    db.create_scalar_function(
        "fft_text",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| {
            let Some(value) = ctx.get::<Option<String>>(0)? else {
                return Ok(String::new());
            };
            Ok(if ctx.get::<bool>(1)? {
                tokens(&plain(&value))
            } else {
                tokens(&value)
            })
        },
    )
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub after: Option<i64>,
    pub date: bool,
    pub unread: Option<bool>,
    pub starred: Option<bool>,
    pub feed_id: Option<i64>,
    pub folder_id: Option<i64>,
    pub tag_id: Option<i64>,
}

#[derive(Serialize)]
pub struct Hit {
    pub id: i64,
    pub title: Option<String>,
    pub url: Option<String>,
    pub excerpt: Vec<String>,
    pub score: f64,
}

// For phrases longer than the snippet window, FTS5 can return a slice
// from inside the match with neither highlight marker. In that case use
// the first highlighted passage and cap it before sending it to clients.
fn excerpt(db: &Connection, query: &str, id: i64, snippet: String) -> Result<Vec<String>> {
    if snippet.contains('\x01') {
        return Ok(snippet
            .replace('\u{200b}', "")
            .split('\x01')
            .map(str::to_owned)
            .collect());
    }
    let mut stmt = db.prepare_cached(
        "SELECT highlight(entries_fts,0,char(1),char(1)),
                highlight(entries_fts,1,char(1),char(1)),
                highlight(entries_fts,2,char(1),char(1))
         FROM entries_fts WHERE rowid=? AND entries_fts MATCH ?",
    )?;
    stmt.query_row((id, query), |row| {
        for col in 0..3 {
            let text = row.get::<_, String>(col)?;
            if let Some(hit) = text.split('\x01').nth(1) {
                let matched = hit.chars().filter(|c| *c != '\u{200b}').take(128).collect();
                return Ok(vec!["…".into(), matched, "…".into()]);
            }
        }
        Ok(vec![snippet.replace('\u{200b}', "")])
    })
}

impl Search {
    pub fn page(
        &self,
        db: &Connection,
        snapshot: i64,
        before: Option<(f64, i64)>,
        limit: u16,
    ) -> Result<Vec<Hit>> {
        // Quote each term as data, including operators and column names.
        let terms = self
            .query
            .split_whitespace()
            .take(65)
            .map(|s| format!("\"{}\"", tokens(s).replace('"', "\"\"")))
            .collect::<Vec<_>>();
        if terms.is_empty() || terms.len() > 64 {
            return Ok(vec![]);
        }
        let score = if self.date {
            "-coalesce(e.published_at,e.updated_at,e.fetched_at)"
        } else {
            "bm25(entries_fts,8,3,1)"
        };
        let mut sql = format!(
            "SELECT entries_fts.rowid AS id,{score} AS score FROM entries_fts
            CROSS JOIN entry_state s ON s.entry_id=entries_fts.rowid "
        );
        if self.date {
            sql.push_str(" CROSS JOIN entries e ON e.id=s.entry_id ")
        }
        sql.push_str(" WHERE entries_fts MATCH ? AND entries_fts.rowid<=?");
        let query = terms.join(" ");
        let mut args = vec![Value::Text(query.clone()), snapshot.into()];
        if let Some(id) = self.after {
            sql.push_str(" AND entries_fts.rowid>?");
            args.push(id.into());
        }
        if let Some(id) = self.feed_id {
            sql.push_str(" AND s.feed_id=?");
            args.push(id.into())
        }
        if let Some(id) = self.folder_id {
            sql.push_str(" AND s.feed_id IN (SELECT id FROM feeds WHERE folder_id=?)");
            args.push(id.into())
        }
        if let Some(id) = self.tag_id {
            sql.push_str(" AND s.entry_id IN (SELECT entry_id FROM entry_tags WHERE tag_id=?)");
            args.push(id.into());
        }
        for (col, flag) in [
            ("read_at", self.unread),
            ("starred_at", self.starred.map(|v| !v)),
        ] {
            if let Some(null) = flag {
                sql.push_str(&format!(
                    " AND s.{col} IS {}NULL",
                    if null { "" } else { "NOT " }
                ))
            }
        }
        if let Some((rank, id)) = before {
            // BM25 uses statistics across the entire index, even for a fixed
            // arrival snapshot. Compare against the cursor row in this same
            // query, falling back to the saved score if it no longer matches.
            let boundary = if self.date {
                "?".to_owned()
            } else {
                args.push(id.into());
                format!(
                    "coalesce((SELECT {score} FROM entries_fts
                    WHERE rowid=? AND entries_fts MATCH ?1),?)"
                )
            };
            sql.push_str(&format!(" AND ({score},-s.entry_id)>({boundary},-?)"));
            args.extend([rank.into(), id.into()]);
        }
        // Only read stored text and calculate snippets for the winning rows.
        let sql = format!(
            "WITH page AS MATERIALIZED ({sql} ORDER BY score,s.entry_id DESC LIMIT ?)
            SELECT e.id,e.title,e.url,snippet(entries_fts,-1,char(1),char(1),'…',20),page.score
            FROM page CROSS JOIN entries e ON e.id=page.id
            CROSS JOIN entries_fts ON entries_fts.rowid=page.id WHERE entries_fts MATCH ?1
            ORDER BY page.score,page.id DESC"
        );
        args.push(i64::from(limit).into());
        db.prepare(&sql)?
            .query_map(params_from_iter(args), |r| {
                Ok(Hit {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    url: r.get(2)?,
                    excerpt: excerpt(db, &query, r.get(0)?, r.get(3)?)?,
                    score: r.get(4)?,
                })
            })?
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_controls_and_alternate_math_encodings() {
        let html = "<p>Article</p><button>Subscribe</button><textarea><b>draft</b></textarea>
            <select><option>Choice</option></select><canvas>Fallback</canvas>
            <math><mi>area</mi><annotation encoding='application/x-tex'>alternate</annotation>
            <mphantom><mi>invisible</mi></mphantom></math>";
        assert_eq!(plain(html), "Article area");
    }
}
