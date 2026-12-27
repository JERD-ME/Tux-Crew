// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Reads as much of XML as the programs of the system write: elements with attributes and texts. What isn't closed or odd is refused as a whole.

/// Nothing real is this deep, and what walks through it calls itself for each level.
const DEEPEST: usize = 100;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    pub tag: String,
    pub attributes: Vec<(String, String)>,
    /// What stands before the first element in it.
    pub text: String,
    pub children: Vec<Node>,
    /// What stands behind it, before the next element.
    tail: String,
}

impl Node {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(n, _)| n == name).map(|(_, value)| value.as_str())
    }

    pub fn child(&self, tag: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.tag == tag)
    }

    /// All elements of this kind, itself and those inside others too, in the order of the text.
    pub fn all(&self, tag: &str) -> Vec<&Node> {
        fn walk<'a>(node: &'a Node, tag: &str, found: &mut Vec<&'a Node>) {
            if node.tag == tag {
                found.push(node);
            }
            node.children.iter().for_each(|c| walk(c, tag, found));
        }
        let mut found = vec![];
        walk(self, tag, &mut found);
        found
    }

    /// Its text with that of everything in it.
    pub fn whole_text(&self) -> String {
        self.children.iter().fold(self.text.clone(), |text, c| text + &c.whole_text() + &c.tail)
    }

    fn say(&mut self, text: &str) {
        match self.children.last_mut() {
            Some(last) => last.tail.push_str(text),
            None => self.text.push_str(text),
        }
    }
}

/// Puts in the letters that are written as &amp; or &#33;
fn plain(text: &str) -> Option<String> {
    let mut parts = text.split('&');
    let mut out = parts.next()?.to_string();
    for part in parts {
        let (name, rest) = part.split_once(';')?;
        out.push(match name {
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "amp" => '&',
            _ => {
                let number = name.strip_prefix('#')?;
                char::from_u32(number.strip_prefix('x').map_or_else(|| number.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok())?)?
            }
        });
        out.push_str(rest);
    }
    Some(out)
}

/// name="value" pairs, and whether the element ends at once.
fn attributes(mut rest: &str) -> Option<(Vec<(String, String)>, bool, &str)> {
    let mut found = vec![];
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('>') {
            return Some((found, false, after));
        }
        if let Some(after) = rest.strip_prefix("/>") {
            return Some((found, true, after));
        }
        let (name, more) = rest.split_once('=')?;
        let more = more.trim_start();
        let mark = more.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = more[1..].split_once(mark)?;
        let name = name.trim_end();
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || "<>/\"'".contains(c)) || value.contains('<') {
            return None;
        }
        found.push((name.into(), plain(value)?));
        rest = after;
    }
}

/// The outermost element.
pub fn read(text: &str) -> Option<Node> {
    let mut open = vec![Node::default()];
    let mut rest = text;
    while let Some((before, more)) = rest.split_once('<') {
        open.last_mut()?.say(&plain(before)?);
        rest = if let Some(comment) = more.strip_prefix("!--") {
            comment.split_once("-->")?.1
        } else if let Some(as_it_is) = more.strip_prefix("![CDATA[") {
            let (inside, after) = as_it_is.split_once("]]>")?;
            open.last_mut()?.say(inside);
            after
        } else if more.starts_with(['?', '!']) {
            more.split_once('>')?.1
        } else if let Some(end) = more.strip_prefix('/') {
            let (name, after) = end.split_once('>')?;
            let done = open.pop().filter(|node| node.tag == name.trim_end())?;
            open.last_mut()?.children.push(done);
            after
        } else {
            let end = more.find(|c: char| c.is_whitespace() || matches!(c, '>' | '/')).filter(|end| *end > 0 && open.len() < DEEPEST)?;
            let (attributes, closed, after) = attributes(&more[end..])?;
            let node = Node { tag: more[..end].into(), attributes, ..Node::default() };
            if closed {
                open.last_mut()?.children.push(node)
            } else {
                open.push(node)
            }
            after
        };
    }
    let whole = open.pop().filter(|_| open.is_empty() && rest.trim().is_empty())?;
    let [root] = <[Node; 1]>::try_from(whole.children).ok()?;
    Some(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_attributes_and_texts() {
        let root = read(
            "<?xml version='1.0'?>\n<!DOCTYPE a><a>one <b id=\"7\" x = 'a > &quot;b&quot;'>x &amp; y&#33;&#x21;</b> two<c/><!-- <d> --> three<e><b/><![CDATA[<4>]]></e></a>\n",
        )
        .unwrap();
        assert_eq!((root.tag.as_str(), root.text.as_str(), root.children.len()), ("a", "one ", 3));
        let b = root.child("b").unwrap();
        assert_eq!((b.get("id"), b.get("x"), b.get("y"), b.text.as_str()), (Some("7"), Some("a > \"b\""), None, "x & y!!"));
        assert_eq!((root.all("b").len(), root.all("a").len(), root.all("z").len()), (2, 1, 0));
        assert_eq!(root.whole_text(), "one x & y!! two three<4>");
    }

    #[test]
    fn what_is_broken_is_refused() {
        for broken in [
            "",
            "no tags",
            "<a><b></a>",
            "<a>",
            "<a",
            "</a>",
            "<!-- <a></a>",
            "<a/><b/>",
            "<a>&nbsp;</a>",
            "<a>&</a>",
            "<a b></a>",
            "<a b=c/>",
            "<a b=\"/>",
            "< a/>",
            "<é b='\u{e9}",
            "<a>&#x110000;</a>",
        ] {
            assert_eq!(read(broken), None, "{broken}");
        }
        assert!(read(&("<a>".repeat(90) + &"</a>".repeat(90))).is_some());
        assert_eq!(read(&("<a>".repeat(200_000) + &"</a>".repeat(200_000))), None);
    }
}
