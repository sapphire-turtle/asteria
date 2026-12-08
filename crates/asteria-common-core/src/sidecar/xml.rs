//! Minimal namespace-aware XML tree.
//!
//! Unlike `xmltree`, attributes keep their namespace URI and prefix, and each element keeps the
//! namespace declarations made on it, so the serializer can write the document back without
//! losing information.
//!
//! Known limitations of the round trip:
//! - xml-rs drops a namespace re-declaration when an outer scope bound the same prefix to the
//!   same URI (checked against every outer level, even if a level in between shadowed it).
//! - Content outside the root element (comments, PIs, doctype) is dropped.
//! - The XML declaration is normalised to `<?xml version="1.0" encoding="UTF-8"?>`.
//! - xml-rs writes `xmlns` declarations before other attributes, so attribute order can change on
//!   the first rewrite of an element that carries declarations.
//! - An unprefixed no-namespace element moved under a default namespace cannot be undeclared,
//!   because xml-rs skips `xmlns=""`.
//! - A binding that `bind_prefixes` adds can be dropped by xml-rs `put_checked` when an outer
//!   scope binds the same prefix and URI but an intermediate scope shadows it.
//! - An xpacket wrapper is rewritten with the standard `begin`/`id` and `end="w"`.

use std::borrow::Cow;
use std::collections::BTreeMap;

use xml::attribute::Attribute as XmlAttribute;
use xml::common::XmlVersion;
use xml::name::Name as XmlName;
use xml::namespace::Namespace;
use xml::reader::{EventReader, ParserConfig, XmlEvent};
use xml::writer::{EmitterConfig, EventWriter, XmlEvent as WriteEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name {
    pub ns: Option<String>,
    pub prefix: Option<String>,
    pub local: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attribute {
    pub name: Name,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Element(Element),
    Text(String),
    CData(String),
    Comment(String),
    ProcessingInstruction { name: String, data: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element {
    pub name: Name,
    /// `(prefix, uri)` declarations made on this element; the default namespace has prefix `""`.
    pub declarations: Vec<(String, String)>,
    pub attributes: Vec<Attribute>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn is(&self, ns: &str, local: &str) -> bool {
        self.name.ns.as_deref() == Some(ns) && self.name.local == local
    }

    /// Value of the attribute with this namespace URI and local name.
    pub fn attr(&self, ns: &str, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.name.ns.as_deref() == Some(ns) && a.name.local == local)
            .map(|a| a.value.as_str())
    }

    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn child(&self, ns: &str, local: &str) -> Option<&Element> {
        self.child_elements().find(|e| e.is(ns, local))
    }

    /// Concatenated text and CDATA children, as they are.
    pub fn raw_text(&self) -> String {
        let mut out = String::new();
        for n in &self.children {
            if let Node::Text(t) | Node::CData(t) = n {
                out.push_str(t);
            }
        }
        out
    }

    /// Concatenated text and CDATA children, trimmed.
    pub fn text(&self) -> String {
        self.raw_text().trim().to_string()
    }
}

fn convert_name(n: &xml::name::OwnedName) -> Name {
    Name {
        ns: n.namespace.clone(),
        prefix: n.prefix.clone(),
        local: n.local_name.clone(),
    }
}

/// Deepest element nesting `parse` accepts (the root is depth 1). The tree is walked
/// recursively (serialize, clone, drop, searches), so the cap also bounds stack use.
pub(crate) const MAX_DEPTH: usize = 128;

/// Parse a document into its root element. Root-level comments and processing instructions
/// (including `<?xpacket?>`) are not kept.
pub(crate) fn parse(bytes: &[u8]) -> Result<Element, String> {
    let config = ParserConfig::new()
        .allow_multiple_root_elements(false)
        .ignore_comments(false)
        .whitespace_to_characters(true);
    let reader = EventReader::new_with_config(bytes, config);

    let mut stack: Vec<Element> = Vec::new();
    let mut ns_stack: Vec<BTreeMap<String, String>> = Vec::new();
    let mut root = None;

    for event in reader {
        match event.map_err(|e| e.to_string())? {
            XmlEvent::StartElement {
                name,
                attributes,
                namespace,
            } => {
                if stack.len() >= MAX_DEPTH {
                    return Err(format!("element depth exceeds {MAX_DEPTH}"));
                }
                let empty = BTreeMap::new();
                let is_root = ns_stack.is_empty();
                let parent = ns_stack.last().unwrap_or(&empty);
                let declarations = namespace
                    .0
                    .iter()
                    .filter(|(p, u)| {
                        // The reader seeds the root scope with xml/xmlns and an empty default.
                        p.as_str() != "xml"
                            && p.as_str() != "xmlns"
                            && !(is_root && p.is_empty() && u.is_empty())
                            && parent.get(*p) != Some(*u)
                    })
                    .map(|(p, u)| (p.clone(), u.clone()))
                    .collect();
                ns_stack.push(namespace.0.clone());
                stack.push(Element {
                    name: convert_name(&name),
                    declarations,
                    attributes: attributes
                        .iter()
                        .map(|a| Attribute {
                            name: convert_name(&a.name),
                            value: a.value.clone(),
                        })
                        .collect(),
                    children: Vec::new(),
                });
            }
            XmlEvent::EndElement { .. } => {
                ns_stack.pop();
                let done = stack.pop().ok_or("unbalanced end tag")?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(Node::Element(done)),
                    None => root = Some(done),
                }
            }
            XmlEvent::Characters(t) | XmlEvent::Whitespace(t) => {
                if let Some(top) = stack.last_mut() {
                    top.children.push(Node::Text(t));
                }
            }
            XmlEvent::CData(t) => {
                if let Some(top) = stack.last_mut() {
                    top.children.push(Node::CData(t));
                }
            }
            XmlEvent::Comment(t) => {
                if let Some(top) = stack.last_mut() {
                    top.children.push(Node::Comment(t));
                }
            }
            XmlEvent::ProcessingInstruction { name, data } => {
                if let Some(top) = stack.last_mut() {
                    top.children
                        .push(Node::ProcessingInstruction { name, data });
                }
            }
            // Outside the root, like the comments and instructions there (see the module doc).
            XmlEvent::StartDocument { .. } | XmlEvent::EndDocument | XmlEvent::Doctype { .. } => {}
        }
    }
    root.ok_or_else(|| "no root element".to_string())
}

const XPACKET_BEGIN: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>";
const XPACKET_END: &str = "<?xpacket end=\"w\"?>";

/// Write `root` as UTF-8, keeping prefixes, declarations, and child order. Text is written as it
/// is in the tree (no pretty-printing). With `xpacket`, the document is wrapped in
/// `<?xpacket?>` instructions and has no XML declaration (it could not come after them).
pub(crate) fn serialize(root: &Element, xpacket: bool) -> Vec<u8> {
    let mut config = EmitterConfig::new()
        .write_document_declaration(false)
        .autopad_comments(false)
        .pad_self_closing(false);
    // Escaped here instead: see `escape_attribute`.
    config.perform_escaping = false;
    let mut w = config.create_writer(Vec::new());
    const OK: &str = "writing to a Vec cannot fail";
    if xpacket {
        w.inner_mut().extend_from_slice(XPACKET_BEGIN.as_bytes());
        w.inner_mut().push(b'\n');
    } else {
        w.write(WriteEvent::StartDocument {
            version: XmlVersion::Version10,
            encoding: Some("UTF-8"),
            standalone: None,
        })
        .expect(OK);
        w.inner_mut().push(b'\n');
    }
    write_element(&mut w, root).expect(OK);
    w.inner_mut().push(b'\n');
    if xpacket {
        w.inner_mut().extend_from_slice(XPACKET_END.as_bytes());
        w.inner_mut().push(b'\n');
    }
    w.into_inner()
}

fn xml_name(n: &Name) -> XmlName<'_> {
    XmlName {
        local_name: &n.local,
        namespace: n.ns.as_deref(),
        prefix: n.prefix.as_deref(),
    }
}

/// An attribute value as written. A reader replaces a literal tab, newline or carriage return
/// in an attribute with a space (XML 1.0 §3.3.3), so they are written as character references
/// to read back unchanged; the writer's own escaping leaves the tab literal.
fn escape_attribute(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// Text as written: what the writer's own escaping escaped.
fn escape_text(t: &str) -> String {
    t.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn write_element(w: &mut EventWriter<Vec<u8>>, e: &Element) -> xml::writer::Result<()> {
    let mut namespace = Namespace::empty();
    for (p, u) in &e.declarations {
        namespace.put(p.as_str(), u.as_str());
    }
    let values: Vec<String> = e
        .attributes
        .iter()
        .map(|a| escape_attribute(&a.value))
        .collect();
    let attributes: Vec<XmlAttribute<'_>> = e
        .attributes
        .iter()
        .zip(&values)
        .map(|(a, v)| XmlAttribute::new(xml_name(&a.name), v))
        .collect();
    w.write(WriteEvent::StartElement {
        name: xml_name(&e.name),
        attributes: Cow::Owned(attributes),
        namespace: Cow::Owned(namespace),
    })?;
    for n in &e.children {
        match n {
            Node::Element(c) => write_element(w, c)?,
            Node::Text(t) => w.write(WriteEvent::Characters(&escape_text(t)))?,
            Node::CData(t) => w.write(WriteEvent::CData(t))?,
            Node::Comment(t) => w.write(WriteEvent::Comment(t))?,
            Node::ProcessingInstruction { name, data } => {
                w.write(WriteEvent::ProcessingInstruction {
                    name,
                    data: data.as_deref(),
                })?;
            }
        }
    }
    w.write(WriteEvent::end_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_local_name_attributes_in_different_namespaces_both_survive() {
        let x = r#"<r xmlns:a="urn:a" xmlns:b="urn:b" a:Rating="1" b:Rating="2" xml:lang="x"/>"#;
        let e = parse(x.as_bytes()).unwrap();
        assert_eq!(e.attr("urn:a", "Rating"), Some("1"));
        assert_eq!(e.attr("urn:b", "Rating"), Some("2"));
        assert_eq!(e.attr("", "Rating"), None);
        assert_eq!(e.attr(super::super::ns::XML, "lang"), Some("x"));
        let a = e.attributes.iter().find(|a| a.value == "1").unwrap();
        assert_eq!(a.name.prefix.as_deref(), Some("a"));
        assert_eq!(
            e.declarations,
            [("a".into(), "urn:a".into()), ("b".into(), "urn:b".into())]
        );
    }

    #[test]
    fn special_characters_read_back_unchanged() {
        let v = "tab\tnl\ncr\r<&>\"'";
        let mut e = parse(b"<r>x</r>").unwrap();
        e.attributes.push(Attribute {
            name: Name {
                ns: None,
                prefix: None,
                local: "v".into(),
            },
            value: v.into(),
        });
        e.children = vec![Node::Text("t\tn\n<&>".into())];
        let back = parse(&serialize(&e, false)).unwrap();
        assert_eq!(back.attributes[0].value, v);
        assert!(matches!(&back.children[0], Node::Text(t) if t == "t\tn\n<&>"));
    }

    #[test]
    fn keeps_child_order_and_node_kinds() {
        let x = "<r><!--c--><a/>t<![CDATA[d]]><?pi x?></r>";
        let e = parse(x.as_bytes()).unwrap();
        assert!(matches!(e.children[0], Node::Comment(_)));
        assert!(matches!(e.children[1], Node::Element(_)));
        assert!(matches!(e.children[2], Node::Text(_)));
        assert!(matches!(e.children[3], Node::CData(_)));
        assert!(matches!(e.children[4], Node::ProcessingInstruction { .. }));
    }

    #[test]
    fn unclosed_tag_is_error() {
        assert!(parse(b"<r><a></r>").is_err());
        assert!(parse(b"<r>").is_err());
        assert!(parse(b"").is_err());
    }

    #[test]
    fn depth_cap_is_inclusive_at_max_depth() {
        let doc = |d: usize| format!("{}{}", "<a>".repeat(d), "</a>".repeat(d));
        assert!(parse(doc(MAX_DEPTH).as_bytes()).is_ok());
        let err = parse(doc(MAX_DEPTH + 1).as_bytes()).unwrap_err();
        assert!(err.contains("depth"), "{err}");
    }

    #[test]
    fn second_root_element_is_error() {
        assert!(parse(b"<a/><b/>").is_err());
    }

    #[test]
    fn serialize_keeps_prefixes_declarations_and_nodes() {
        let x = r#"<a:r xmlns:a="urn:a" xmlns="urn:d"><!--c--><b x="1 &amp; &quot;2&quot;" a:y="3"><k:z xmlns:k="urn:k"/>t &lt; u<![CDATA[<d>]]><?pi x?></b><e/></a:r>"#;
        let e = parse(x.as_bytes()).unwrap();
        let out = String::from_utf8(serialize(&e, false)).unwrap();
        assert_eq!(parse(out.as_bytes()).unwrap(), e);
        for needle in [
            "<a:r ",
            "xmlns:a=\"urn:a\"",
            "xmlns=\"urn:d\"",
            "<k:z xmlns:k=\"urn:k\"/>",
            "<!--c-->",
            "<![CDATA[<d>]]>",
            "<?pi x?>",
            "<e/>",
        ] {
            assert!(out.contains(needle), "missing {needle} in {out}");
        }
    }

    #[test]
    fn serialize_xpacket_wraps_without_xml_declaration() {
        let e = parse(b"<r/>").unwrap();
        let out = String::from_utf8(serialize(&e, true)).unwrap();
        assert!(out.starts_with("<?xpacket begin=\"\u{feff}\""));
        assert!(!out.contains("<?xml"));
        assert!(out.trim_end().ends_with("<?xpacket end=\"w\"?>"));
        assert!(
            String::from_utf8(serialize(&e, false))
                .unwrap()
                .starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>")
        );
    }
}
