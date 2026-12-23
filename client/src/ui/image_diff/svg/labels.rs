//! Convert plain XHTML labels (e.g. Mermaid) to vector text before usvg drops foreignObject.
use std::fmt::Write;
use std::sync::Arc;

use gpui::{IndentAdjustment, LineFragment, TextSystem, font, px};
use resvg::usvg::roxmltree::{Document, Node};

const SVG: &str = "http://www.w3.org/2000/svg";
const XHTML: &str = "http://www.w3.org/1999/xhtml";

fn length(value: &str) -> Option<f32> {
    let value = value.trim().trim_end_matches("px").parse::<f32>().ok()?;
    value.is_finite().then_some(value)
}

fn property<'a>(style: &'a str, key: &str) -> Option<&'a str> {
    style.split(';').find_map(|pair| {
        let (name, value) = pair.split_once(':')?;
        (name.trim() == key).then(|| value.trim())
    })
}

// Mermaid exports the diagram's default text color in its first CSS rule.
fn diagram_style(source: &str) -> Option<&str> {
    let (_, css) = source.split_once("<style>")?;
    let (_, rule) = css.split_once('{')?;
    Some(rule.split_once('}')?.0)
}

pub(super) fn light_canvas(source: &str) -> bool {
    source.contains("aria-roledescription=")
        && source.contains("graphics-document")
        && diagram_style(source)
            .and_then(|style| property(style, "fill"))
            .and_then(|fill| gpui::Rgba::try_from(fill).ok())
            .is_some_and(|c| c.r.max(c.g).max(c.b) < 0.5)
}

// Only copy text. Never interpret HTML, load resources or emit arbitrary markup.
fn label_text(div: Node<'_, '_>) -> Option<String> {
    let mut text = String::new();
    for node in div.descendants() {
        if node.is_text() {
            text.push_str(node.text()?);
        } else if node.is_element() {
            match node.tag_name().name() {
                "br" => text.push('\n'),
                "p" if !text.is_empty() => text.push('\n'),
                "div" | "span" | "p" | "b" | "i" | "strong" | "em" => {}
                _ => return None,
            }
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

pub(super) fn convert(source: &str, fonts: &Arc<TextSystem>) -> Option<String> {
    if !source.contains("foreignObject") {
        return None;
    }
    let xml = Document::parse(source).ok()?;
    let style = diagram_style(source).unwrap_or_default();
    let family = property(style, "font-family")
        .unwrap_or("Arial")
        .split(',')
        .next()?
        .trim()
        .trim_matches(['"', '\'']);
    let em = property(style, "font-size")
        .and_then(length)
        .filter(|v| (1.0..=512.).contains(v))
        .unwrap_or(16.);
    let face = font(family.to_owned());
    let id = fonts.resolve_font(&face);
    // The wrapper counts the space after a word, but the line is painted trimmed.
    let space = fonts.layout_width(id, px(em), ' ');
    let mut wrapper = fonts.line_wrapper(face, px(em));
    let mut output = String::with_capacity(source.len());
    let mut offset = 0;
    for node in xml
        .descendants()
        .filter(|n| n.has_tag_name((SVG, "foreignObject")))
    {
        let Some(div) = node
            .first_element_child()
            .filter(|n| n.has_tag_name((XHTML, "div")))
        else {
            continue;
        };
        let attr = |name| node.attribute(name).and_then(length);
        let (Some(w), Some(h)) = (attr("width"), attr("height")) else {
            continue;
        };
        if w <= 0. || h <= 0. || node.range().len() > 16 * 1024 || node.range().start < offset {
            continue;
        }
        let Some(text) = label_text(div) else {
            continue;
        };
        let style = div.attribute("style").unwrap_or("");
        let wrap = property(style, "white-space") != Some("nowrap");
        let mut lines = Vec::new();
        for paragraph in text.trim().lines() {
            let mut start = 0;
            if wrap {
                for boundary in wrapper.wrap_line(
                    &[LineFragment::text(paragraph)],
                    px(w) + space,
                    IndentAdjustment::NoIndent,
                ) {
                    lines.push(paragraph[start..boundary.ix].trim());
                    start = boundary.ix;
                }
            }
            lines.push(paragraph[start..].trim());
        }
        let x = attr("x").unwrap_or(0.);
        let y = attr("y").unwrap_or(0.);
        let row = (h / lines.len() as f32).min(em * 1.5);
        let size = em.min(row);
        let cap = f32::from(fonts.cap_height(id, px(size)));
        let mut baseline = y + (h - row * (lines.len() - 1) as f32 + cap) / 2.;
        output.push_str(&source[offset..node.range().start]);
        offset = node.range().end;
        output.push_str(r#"<g xmlns="http://www.w3.org/2000/svg""#);
        if let Some(transform) = node.attribute_node("transform") {
            output.push(' ');
            output.push_str(&source[transform.range()]);
        }
        output.push('>');
        if div.attribute("class") == Some("labelBkg") {
            write!(
                output,
                r##"<rect x="{x}" y="{y}" width="{w}" height="{h}" style="fill:#eee;opacity:1"/>"##
            )
            .ok()?;
        }
        let center = x + w / 2.;
        write!(
            output,
            r#"<text text-anchor="middle" font-size="{size}" stroke="none">"#
        )
        .ok()?;
        for line in lines {
            write!(output, r#"<tspan x="{center}" y="{baseline}">"#).ok()?;
            for c in line.chars() {
                match c {
                    '&' => output.push_str("&amp;"),
                    '<' => output.push_str("&lt;"),
                    '>' => output.push_str("&gt;"),
                    _ => output.push(c),
                }
            }
            output.push_str("</tspan>");
            baseline += row;
        }
        output.push_str("</text></g>");
        if output.len() > source.len() + 2 * 1024 * 1024 {
            return None;
        }
    }
    if offset == 0 {
        return None;
    }
    output.push_str(&source[offset..]);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mermaid_labels_wrap_and_remain_plain_text() {
        let fonts = Arc::new(TextSystem::new(Arc::new(gpui::NoopTextSystem::new())));
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" role="graphics-document document" aria-roledescription="flowchart-v2">
          <style>#container{font-size:16px;fill:#333;}</style>
          <foreignObject width="50" height="72" transform="translate(4 8)">
            <div xmlns="http://www.w3.org/1999/xhtml"><span><p>тест тест<br/>&lt;A&amp;B&gt;</p></span></div>
          </foreignObject>
          <text>SVG</text>
        </svg>"##;
        assert!(light_canvas(source));
        assert!(!light_canvas(&source.replace("#333", "#eee")));
        let svg = convert(source, &fonts).unwrap();
        let xml = Document::parse(&svg).unwrap();
        let lines: Vec<_> = xml
            .descendants()
            .filter(|n| n.has_tag_name((SVG, "tspan")))
            .collect();
        assert_eq!(
            lines.iter().filter_map(Node::text).collect::<Vec<_>>(),
            ["тест", "тест", "<A&B>"]
        );
        assert!(lines.iter().all(|n| n.attribute("x") == Some("25")));
        assert!(svg.contains("translate(4 8)"));
        assert!(svg.contains("<text>SVG</text>"));
        assert!(convert(&svg, &fonts).is_none());
        assert!(convert(&source.replace("<br/>", "<script>ignored</script>"), &fonts).is_none());
    }
}
