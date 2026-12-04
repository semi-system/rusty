//! The formatting of a composed message (docs/design-webmail.md: sanitised HTML built from a small, fixed rich-text model). The browser sends no HTML: it sends blocks of lines of runs, and the HTML is
//! written here, every piece of text escaped, so nothing the editor holds can add an element or an attribute.

use serde::Deserialize;

pub const MAX_RUNS: usize = 20_000;
const MAX_LINK: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    P,
    Quote,
    Ul,
    Ol,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub s: String,
    #[serde(default)]
    pub b: bool,
    #[serde(default)]
    pub i: bool,
    #[serde(default)]
    pub u: bool,
    pub href: Option<String>,
    /// A picture in the line: the place of its file among the files of the message.
    pub img: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub t: Kind,
    pub lines: Vec<Vec<Run>>,
}

/// The `Content-ID` of the file at place `n`, as the HTML names it.
pub fn content_id(n: usize) -> String {
    format!("part{n}@inline")
}

fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
}

/// A link a message may carry: the web or mail, one line.
fn link(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    href.len() <= MAX_LINK && !href.chars().any(|c| c.is_control() || c.is_whitespace()) && ["http://", "https://", "mailto:"].iter().any(|p| lower.starts_with(p))
}

fn line(out: &mut String, runs: &[Run]) {
    for r in runs {
        if let Some(n) = r.img {
            out.push_str(&format!("<img src=\"cid:{}\" alt=\"\" style=\"max-width:100%\">", content_id(n)));
            continue;
        }
        let href = r.href.as_deref().filter(|h| link(h));
        if let Some(h) = href {
            out.push_str("<a href=\"");
            escape(out, h);
            out.push_str("\">");
        }
        for (on, tag) in [(r.b, "<b>"), (r.i, "<i>"), (r.u, "<u>")] {
            if on {
                out.push_str(tag);
            }
        }
        escape(out, &r.s);
        for (on, tag) in [(r.u, "</u>"), (r.i, "</i>"), (r.b, "</b>")] {
            if on {
                out.push_str(tag);
            }
        }
        if href.is_some() {
            out.push_str("</a>");
        }
    }
}

/// The HTML of the message; `None` when there are more runs than a message may have.
pub fn html(blocks: &[Block]) -> Option<String> {
    if blocks.iter().map(|b| b.lines.iter().map(|l| l.len() + 1).sum::<usize>() + 1).sum::<usize>() > MAX_RUNS {
        return None;
    }
    let mut out = String::new();
    for block in blocks {
        let (open, close) = match block.t {
            Kind::P => ("<div>", "</div>"),
            Kind::Quote => ("<blockquote style=\"margin:0 0 0 .8ex;border-left:1px solid #ccc;padding-left:1ex\">", "</blockquote>"),
            Kind::Ul => ("<ul>", "</ul>"),
            Kind::Ol => ("<ol>", "</ol>"),
        };
        out.push_str(open);
        for (n, runs) in block.lines.iter().enumerate() {
            match block.t {
                Kind::Ul | Kind::Ol => {
                    out.push_str("<li>");
                    line(&mut out, runs);
                    out.push_str("</li>");
                }
                Kind::P | Kind::Quote => {
                    if n > 0 {
                        out.push_str("<br>");
                    }
                    line(&mut out, runs);
                    // A last line that is empty needs a second break to be seen.
                    if runs.is_empty() && n + 1 == block.lines.len() {
                        out.push_str("<br>");
                    }
                }
            }
        }
        out.push_str(close);
        out.push_str("\r\n");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str) -> Run {
        Run { s: s.into(), ..Run::default() }
    }

    #[test]
    fn what_is_typed_is_text_and_only_web_and_mail_links_are_links() {
        assert_eq!(html(&[Block { t: Kind::P, lines: vec![vec![Run { img: Some(2), ..Run::default() }]] }]).unwrap(), "<div><img src=\"cid:part2@inline\" alt=\"\" style=\"max-width:100%\"></div>\r\n");
        let hostile = Run { b: true, href: Some("javascript:alert(1)".into()), ..run("<script>x</script> & \"q\"") };
        let good = Run { href: Some("https://one.test/?a=1&b=\"2".into()), ..run("site") };
        let h = html(&[Block { t: Kind::P, lines: vec![vec![hostile, good]] }]).unwrap();
        assert_eq!(h, "<div><b>&lt;script&gt;x&lt;/script&gt; &amp; &quot;q&quot;</b><a href=\"https://one.test/?a=1&amp;b=&quot;2\">site</a></div>\r\n");
    }

    #[test]
    fn lists_quotes_and_empty_lines_keep_their_shape_and_a_flood_is_refused() {
        let h = html(&[Block { t: Kind::P, lines: vec![vec![run("a")], vec![]] }, Block { t: Kind::Ul, lines: vec![vec![run("x")], vec![run("y")]] }]).unwrap();
        assert_eq!(h, "<div>a<br><br></div>\r\n<ul><li>x</li><li>y</li></ul>\r\n");
        assert!(html(&[Block { t: Kind::P, lines: vec![Vec::new(); MAX_RUNS] }]).is_none());
    }
}
