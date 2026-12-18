use std::fmt;

use instant_xml::{Deserializer, Error, FromXml, Id, Kind, Serializer, ToXml, from_str};

use super::{
    Content,
    load::load_str,
    mixed::{
        Node, TextOrChild, deserialize_content, for_each_item, put_items, serialize_content,
        take_items,
    },
    model::AnyElement,
};

pub(crate) const SVG_NS: &str = "http://www.w3.org/2000/svg";

pub(crate) const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// An element in the SVG namespace (inside `<artwork>`), kept generically
///
/// Its attributes are kept in document order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Svg {
    pub name: String,
    pub attrs: Vec<ForeignAttr>,
    pub content: Vec<Content<Self>>,
}

impl Svg {
    /// Parse a standalone SVG document (for `<artwork src="...">`)
    pub(crate) fn parse(data: &str) -> Result<Self, String> {
        let text = load_str(data).map_err(|e| e.to_string())?;
        from_str(&text).map_err(|e| e.to_string())
    }

    /// Insert `<desc>text</desc>` (followed by a newline) as the first child
    ///
    /// The preptool does this with an `<artwork>`'s `alt` text.
    pub fn insert_desc(&mut self, text: &str) {
        let desc = Self {
            name: "desc".to_owned(),
            attrs: Vec::new(),
            content: vec![Content::Text(text.to_owned())],
        };
        self.content.insert(0, Content::Element(desc));
        self.content.insert(1, Content::Text("\n".to_owned()));
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|attr| attr.ns.is_empty() && attr.name == name)
            .map(|attr| attr.value.as_str())
    }

    pub fn children(&self) -> impl Iterator<Item = &Self> {
        self.content.iter().filter_map(|c| c.element())
    }
}

impl Node for Svg {
    fn tag(&self) -> &str {
        &self.name
    }

    fn attr(&self, name: &str) -> Option<&str> {
        Self::attr(self, name)
    }

    fn attr_slot(&mut self, _: &str) -> Option<&mut Option<String>> {
        None
    }

    fn attr_names(&self) -> &'static [&'static str] {
        &[]
    }

    fn defaults(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn for_each_child(&self, f: &mut dyn FnMut(&dyn Node)) {
        for child in self.children() {
            f(child);
        }
    }

    fn for_each_child_mut(&mut self, f: &mut dyn FnMut(&mut dyn Node)) {
        for child in self.content.iter_mut().filter_map(|c| c.element_mut()) {
            f(child);
        }
    }

    fn child_nodes(&self) -> Vec<&dyn Node> {
        self.children().map(|c| c as &dyn Node).collect()
    }

    fn child_nodes_mut(&mut self) -> Vec<&mut dyn Node> {
        self.content
            .iter_mut()
            .filter_map(|c| c.element_mut())
            .map(|c| c as &mut dyn Node)
            .collect()
    }

    fn items(&self) -> Vec<TextOrChild<'_>> {
        self.content
            .iter()
            .map(|item| match item {
                Content::Text(text) => TextOrChild::Text(text),
                Content::Element(element) => TextOrChild::Child(element),
            })
            .collect()
    }

    fn for_each_item(&self, f: &mut dyn FnMut(TextOrChild<'_>)) {
        for_each_item(&self.content, f)
    }

    fn own_text(&self) -> String {
        self.content.iter().filter_map(|c| c.text()).collect()
    }

    fn take_items(&mut self) -> Vec<super::mixed::Item> {
        take_items(&mut self.content)
    }

    fn put_items(&mut self, items: Vec<super::mixed::Item>) -> Result<(), AnyElement> {
        put_items(&mut self.content, items)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl super::mixed::ChildNode for Svg {
    fn node(&self) -> &dyn Node {
        self
    }

    fn node_mut(&mut self) -> &mut dyn Node {
        self
    }
}

impl ToXml for Svg {
    fn serialize<W: fmt::Write + ?Sized>(
        &self,
        _: Option<Id<'_>>,
        serializer: &mut Serializer<'_, W>,
    ) -> Result<(), Error> {
        let element =
            serializer.write_start(&self.name, SVG_NS, None::<instant_xml::ser::Context<0>>)?;
        for attr in &self.attrs {
            serializer.write_attr(&attr.qname(), "", attr.value.as_str())?;
        }

        if self.content.is_empty() {
            return serializer.end_empty();
        }

        serializer.end_start()?;
        serialize_content(&self.content, serializer)?;
        serializer.write_close(element)
    }
}

impl<'xml> FromXml<'xml> for Svg {
    fn matches(id: Id<'_>, _: Option<Id<'_>>) -> bool {
        id.ns == SVG_NS
    }

    fn deserialize<'cx>(
        into: &mut Self::Accumulator,
        _: &'static str,
        deserializer: &mut Deserializer<'cx, 'xml>,
    ) -> Result<(), Error> {
        let name = deserializer.parent().name.to_owned();
        let mut attrs = Vec::new();
        let content = deserialize_content(deserializer, "svg", |id, value| {
            attrs.push(ForeignAttr {
                ns: id.ns.to_owned(),
                name: id.name.to_owned(),
                value: value.into_owned(),
            });
            Ok(())
        })?;

        *into = Some(Self {
            name,
            attrs,
            content,
        });
        Ok(())
    }

    type Accumulator = Option<Self>;
    const KIND: Kind = Kind::Element;
}

impl TryFrom<AnyElement> for Svg {
    type Error = AnyElement;

    fn try_from(e: AnyElement) -> Result<Self, AnyElement> {
        match e {
            AnyElement::Svg(e) => Ok(e),
            other => Err(other),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ForeignAttr {
    /// Namespace URI, empty for unqualified attributes
    pub ns: String,
    pub name: String,
    pub value: String,
}

impl ForeignAttr {
    /// Name with the conventional prefix for its namespace
    pub fn qname(&self) -> String {
        match self.ns.as_str() {
            "" => self.name.clone(),
            XLINK_NS => format!("xlink:{}", self.name),
            super::mixed::XML_NS => format!("xml:{}", self.name),
            ns => format!("{{{ns}}}{}", self.name),
        }
    }
}

impl From<Svg> for AnyElement {
    fn from(e: Svg) -> Self {
        Self::Svg(e)
    }
}
