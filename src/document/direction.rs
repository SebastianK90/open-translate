//! The writing direction in Word and PowerPoint files. A translation into Arabic needs
//! paragraphs from right to left: otherwise names and numbers change their places in a
//! sentence and the period stands on the wrong side. The same goes for the way back.
use super::rtl;
use anyhow::Result;
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use std::ops::Range;

/// Compares the letters of all texts with those of their translations.
#[derive(Default)]
pub(super) struct Letters {
    /// How many more letters are written from right to left than from left to right.
    before: i64,
    after: i64,
}

impl Letters {
    pub(super) fn count(&mut self, text: &str, translation: &str) {
        let more = |text: &str| -> i64 {
            let letters = text.chars().filter(|c| c.is_alphabetic());
            letters
                .map(|c| if rtl::from_right(c) { 1 } else { -1 })
                .sum()
        };
        self.before += more(text);
        self.after += more(translation);
    }

    /// The direction that paragraphs need now, `true` for from right to left. None when
    /// neither the text nor its translation is written from right to left.
    pub(super) fn right(&self) -> Option<bool> {
        (self.before > 0 || self.after > 0).then_some(self.after > 0)
    }
}

/// The order that Word asks for in the properties of a paragraph and of a run.
const PARAGRAPH: &[&str] = &[
    "w:pStyle",
    "w:keepNext",
    "w:keepLines",
    "w:pageBreakBefore",
    "w:framePr",
    "w:widowControl",
    "w:numPr",
    "w:suppressLineNumbers",
    "w:pBdr",
    "w:shd",
    "w:tabs",
    "w:suppressAutoHyphens",
    "w:kinsoku",
    "w:wordWrap",
    "w:overflowPunct",
    "w:topLinePunct",
    "w:autoSpaceDE",
    "w:autoSpaceDN",
    "w:bidi",
];
const RUN: &[&str] = &[
    "w:rStyle",
    "w:rFonts",
    "w:b",
    "w:bCs",
    "w:i",
    "w:iCs",
    "w:caps",
    "w:smallCaps",
    "w:strike",
    "w:dstrike",
    "w:outline",
    "w:shadow",
    "w:emboss",
    "w:imprint",
    "w:noProof",
    "w:snapToGrid",
    "w:vanish",
    "w:webHidden",
    "w:color",
    "w:spacing",
    "w:w",
    "w:kern",
    "w:position",
    "w:sz",
    "w:szCs",
    "w:highlight",
    "w:u",
    "w:effect",
    "w:bdr",
    "w:shd",
    "w:fitText",
    "w:vertAlign",
    "w:rtl",
];

/// A change of the file: what stands there instead of a part of it.
type Edit = (Range<usize>, String);

/// An open paragraph or run.
struct Part {
    /// Its properties, or the empty place for them.
    properties: Range<usize>,
    text: bool,
    letters: bool,
    arabic: bool,
    /// The changes of the runs in this paragraph.
    runs: Vec<Edit>,
}

impl Part {
    fn new(start: usize) -> Self {
        Self {
            properties: start..start,
            text: false,
            letters: false,
            arabic: false,
            runs: Vec::new(),
        }
    }
}

/// Sets the direction of the paragraphs in a translated part: from right to left for those
/// with Arabic letters, or from left to right for those without.
pub(super) fn set(xml: &str, right: bool) -> Result<String> {
    let mut reader = Reader::from_str(xml);
    let mut edits: Vec<Edit> = Vec::new();
    // A text box has paragraphs within a run of another paragraph.
    let mut paragraphs: Vec<Part> = Vec::new();
    let mut runs: Vec<Part> = Vec::new();
    let mut in_text = false;
    // Whether the text of this PowerPoint shape starts at the edge unless it says otherwise.
    let mut at_edge = false;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        let mut end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let open = matches!(event, Event::Start(_));
                match e.name().as_ref() {
                    "w:p" | "a:p" if open => paragraphs.push(Part::new(end)),
                    "w:r" if open => runs.push(Part::new(end)),
                    "w:t" | "a:t" => in_text = open,
                    name @ ("w:pPr" | "a:pPr" | "w:rPr") => {
                        let parts = if name == "w:rPr" {
                            &mut runs
                        } else {
                            &mut paragraphs
                        };
                        if open {
                            reader.read_to_end(e.name())?;
                            end = reader.buffer_position() as usize;
                        }
                        // The first ones: a text box in the run can have more.
                        if let Some(part) = parts.last_mut().filter(|p| p.properties.is_empty()) {
                            part.properties = start..end;
                        }
                    }
                    _ => at_edge = starts_at_edge(e, at_edge)?,
                }
            }
            Event::Text(_) if in_text => {
                let text = &xml[start..end];
                for part in paragraphs.last_mut().into_iter().chain(runs.last_mut()) {
                    part.text = true;
                    part.letters |= text.contains(char::is_alphabetic);
                    part.arabic |= rtl::contains(text);
                }
            }
            Event::End(e) => match e.name().as_ref() {
                "w:t" | "a:t" => in_text = false,
                "w:r" => {
                    let (run, paragraph) = (runs.pop(), paragraphs.last_mut());
                    let (Some(run), Some(paragraph)) = (run, paragraph) else {
                        continue;
                    };
                    let old = &xml[run.properties.clone()];
                    let turns = match right {
                        // Signs without letters between Arabic words turn as well.
                        true => run.text && (run.arabic || !run.letters),
                        false => old.contains("<w:rtl"),
                    };
                    if turns {
                        let new = turned_run(old, right);
                        paragraph.runs.push((run.properties, new));
                    }
                }
                name @ ("w:p" | "a:p") => {
                    let Some(part) = paragraphs.pop() else {
                        continue;
                    };
                    let turns = if right {
                        part.arabic
                    } else {
                        part.text && !part.arabic
                    };
                    if turns {
                        let old = &xml[part.properties.clone()];
                        let new = match name {
                            "w:p" => put(old, "w:pPr", PARAGRAPH, "w:bidi", &flag("w:bidi", right)),
                            _ => turned_slide_text(old, right, at_edge)?,
                        };
                        edits.push((part.properties, new));
                        edits.extend(part.runs);
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(xml.len() + 32 * edits.len());
    let mut at = 0;
    for (range, new) in edits {
        out.push_str(&xml[at..range.start]);
        out.push_str(&new);
        at = range.end;
    }
    out.push_str(&xml[at..]);
    Ok(out)
}

fn flag(name: &str, on: bool) -> String {
    let value = if on { "" } else { " w:val=\"0\"" };
    format!("<{name}{value}/>")
}

/// The elements directly within the properties of a paragraph or run.
fn children(properties: &str) -> Vec<(String, Range<usize>)> {
    let mut reader = Reader::from_str(properties);
    let mut found = Vec::new();
    let mut inside = false;
    loop {
        let start = reader.buffer_position() as usize;
        let name = match reader.read_event() {
            Ok(Event::Start(_)) if !inside => {
                inside = true;
                continue;
            }
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_owned();
                if reader.read_to_end(e.name()).is_err() {
                    return found;
                }
                name
            }
            Ok(Event::Empty(e)) if inside => e.name().as_ref().to_owned(),
            Ok(Event::Eof) | Err(_) => return found,
            Ok(_) => continue,
        };
        found.push((name, start..reader.buffer_position() as usize));
    }
}

/// Puts an element into the properties `outer`, at its place in `order`, instead of the one
/// of this name that they have.
fn put(properties: &str, outer: &str, order: &[&str], name: &str, element: &str) -> String {
    let children = children(properties);
    let place = |name: &str| order.iter().position(|&n| n == name).unwrap_or(order.len());
    let old = children.iter().find(|(n, _)| n == name);
    let next = children.iter().find(|(n, _)| place(n) > place(name));
    let range = match (old, next, properties.rfind("</")) {
        (Some((_, old)), _, _) => old.clone(),
        (_, Some((_, next)), _) => next.start..next.start,
        (_, _, Some(end)) => end..end,
        // No properties yet, or empty ones.
        _ => return format!("<{outer}>{element}</{outer}>"),
    };
    format!(
        "{}{element}{}",
        &properties[..range.start],
        &properties[range.end..]
    )
}

/// Word has a second set of bold, italic and size for text from right to left.
fn turned_run(old: &str, right: bool) -> String {
    let mut new = put(old, "w:rPr", RUN, "w:rtl", &flag("w:rtl", right));
    for (left, complex) in [("w:b", "w:bCs"), ("w:i", "w:iCs"), ("w:sz", "w:szCs")] {
        let (from, to) = if right {
            (left, complex)
        } else {
            (complex, left)
        };
        let children = children(old);
        let has = |name: &str| children.iter().find(|(n, _)| n == name);
        if let (Some((_, range)), None) = (has(from), has(to)) {
            let element = old[range.clone()].replace(from, to);
            new = put(&new, "w:rPr", RUN, to, &element);
        }
    }
    new
}

/// Whether text starts at the edge after this element, neither in the middle nor elsewhere.
/// The title, the date, the footer and the page number get their place from the layout.
fn starts_at_edge(e: &BytesStart<'_>, now: bool) -> Result<bool> {
    let name = e.name();
    let level = |name: &str| name == "a:defPPr" || name.starts_with("a:lvl");
    Ok(match name.as_ref() {
        "p:sp" | "a:tc" => true,
        "p:ph" => {
            let kind = e.try_get_attribute("type")?;
            now && kind.is_none_or(|kind| matches!(kind.value.as_ref(), "body" | "obj"))
        }
        name if level(name) => now && e.try_get_attribute("algn")?.is_none(),
        _ => now,
    })
}

/// PowerPoint keeps the side of the text apart from its direction, so both change.
fn turned_slide_text(old: &str, right: bool, at_edge: bool) -> Result<String> {
    let mut reader = Reader::from_str(old);
    let (original, empty) = match reader.read_event()? {
        Event::Start(e) => (e, false),
        Event::Empty(e) => (e, true),
        _ => (BytesStart::new("a:pPr"), true),
    };
    let rest = &old[reader.buffer_position() as usize..];
    let now = original.try_get_attribute("rtl")?;
    if now.is_some_and(|now| matches!(now.value.as_ref(), "1" | "true") == right) {
        return Ok(old.to_owned());
    }
    let (rtl, from, to) = if right {
        ("1", "l", "r")
    } else {
        ("0", "r", "l")
    };
    let mut element = BytesStart::new("a:pPr");
    let mut side = at_edge.then_some(to.to_owned());
    for attr in original.attributes() {
        let attr = attr?;
        match attr.key.as_ref() {
            "rtl" => {}
            "algn" if attr.value == from => side = Some(to.to_owned()),
            "algn" => side = Some(attr.value.into_owned()),
            _ => element.push_attribute(attr),
        }
    }
    if let Some(side) = &side {
        element.push_attribute(("algn", side.as_str()));
    }
    element.push_attribute(("rtl", rtl));
    let end = if empty { "/" } else { "" };
    Ok(format!("<{}{end}>{rest}", element.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_word_paragraphs_get_their_direction_in_the_right_place() {
        let xml = "<w:p><w:pPr><w:pStyle w:val=\"a\"/><w:jc w:val=\"both\"/></w:pPr>\
            <w:r><w:rPr><w:b/><w:sz w:val=\"28\"/><w:u w:val=\"single\"/></w:rPr><w:t>مرحبا</w:t></w:r>\
            <w:r><w:t> (</w:t></w:r><w:r><w:t>Open Translate</w:t></w:r></w:p>\
            <w:p><w:r><w:t>(5)</w:t></w:r></w:p><w:p><w:r><w:t>English</w:t></w:r></w:p>";
        assert_eq!(
            set(xml, true).unwrap(),
            "<w:p><w:pPr><w:pStyle w:val=\"a\"/><w:bidi/><w:jc w:val=\"both\"/></w:pPr>\
            <w:r><w:rPr><w:b/><w:bCs/><w:sz w:val=\"28\"/><w:szCs w:val=\"28\"/><w:u w:val=\"single\"/>\
            <w:rtl/></w:rPr><w:t>مرحبا</w:t></w:r>\
            <w:r><w:rPr><w:rtl/></w:rPr><w:t> (</w:t></w:r><w:r><w:t>Open Translate</w:t></w:r></w:p>\
            <w:p><w:r><w:t>(5)</w:t></w:r></w:p><w:p><w:r><w:t>English</w:t></w:r></w:p>"
        );
    }

    #[test]
    fn a_word_translation_from_arabic_runs_from_left_to_right() {
        let xml = "<w:p><w:pPr><w:bidi/><w:rPr><w:rtl/></w:rPr></w:pPr>\
            <w:r><w:rPr><w:bCs/><w:rtl/></w:rPr><w:t>Hello</w:t></w:r></w:p>\
            <w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/></w:rPr><w:t>مرحبا</w:t></w:r></w:p>";
        assert_eq!(
            set(xml, false).unwrap(),
            "<w:p><w:pPr><w:bidi w:val=\"0\"/><w:rPr><w:rtl/></w:rPr></w:pPr>\
            <w:r><w:rPr><w:b/><w:bCs/><w:rtl w:val=\"0\"/></w:rPr><w:t>Hello</w:t></w:r></w:p>\
            <w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/></w:rPr><w:t>مرحبا</w:t></w:r></w:p>"
        );
    }

    #[test]
    fn text_boxes_in_an_arabic_paragraph_keep_their_own_direction() {
        let inner = "<w:p><w:r><w:t>English</w:t></w:r></w:p>";
        let xml = |properties: &str, run: &str| {
            format!(
                "<w:p>{properties}<w:r><w:pict>{inner}</w:pict></w:r><w:r>{run}<w:t>مرحبا</w:t></w:r></w:p>"
            )
        };
        assert_eq!(
            set(&xml("", ""), true).unwrap(),
            xml("<w:pPr><w:bidi/></w:pPr>", "<w:rPr><w:rtl/></w:rPr>")
        );
    }

    #[test]
    fn arabic_slides_stand_at_the_right_except_for_what_the_layout_places() {
        let shape = |head: &str, properties: &str| {
            format!("<p:sp>{head}<a:p>{properties}<a:r><a:t>مرحبا</a:t></a:r></a:p></p:sp>")
        };
        for (head, old, new) in [
            ("", "", "<a:pPr algn=\"r\" rtl=\"1\"/>"),
            (
                "<p:ph idx=\"1\"/>",
                "<a:pPr marL=\"9\" algn=\"l\"><a:buNone/></a:pPr>",
                "<a:pPr marL=\"9\" algn=\"r\" rtl=\"1\"><a:buNone/></a:pPr>",
            ),
            (
                "",
                "<a:pPr algn=\"ctr\"/>",
                "<a:pPr algn=\"ctr\" rtl=\"1\"/>",
            ),
            ("<p:ph type=\"title\"/>", "", "<a:pPr rtl=\"1\"/>"),
            ("<a:lvl1pPr algn=\"ctr\"/>", "", "<a:pPr rtl=\"1\"/>"),
            (
                "",
                "<a:pPr algn=\"l\" rtl=\"1\"/>",
                "<a:pPr algn=\"l\" rtl=\"1\"/>",
            ),
        ] {
            assert_eq!(set(&shape(head, old), true).unwrap(), shape(head, new));
        }
        assert_eq!(
            set(
                "<p:sp><a:p><a:pPr algn=\"r\" rtl=\"1\"/><a:r><a:t>Hello</a:t></a:r></a:p></p:sp>",
                false
            )
            .unwrap(),
            "<p:sp><a:p><a:pPr algn=\"l\" rtl=\"0\"/><a:r><a:t>Hello</a:t></a:r></a:p></p:sp>"
        );
    }

    #[test]
    fn only_translations_with_arabic_change_the_direction() {
        for (text, translation, right) in [
            ("Hallo", "Hello", None),
            ("Hallo Welt", "مرحبا", Some(true)),
            ("مرحبا", "Hello", Some(false)),
            ("مرحبا Welt und noch mehr", "Hello world and more", None),
            ("2026", "2026", None),
        ] {
            let mut letters = Letters::default();
            letters.count(text, translation);
            assert_eq!(letters.right(), right, "{text}");
        }
    }
}
