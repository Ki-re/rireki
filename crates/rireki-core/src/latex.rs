//! Filling in a LaTeX master without letting the text become code.
//!
//! A master marks in comments what may change. A slot is a text that can be replaced; a block is a
//! part that can be left out or moved among its neighbours:
//!
//! ```latex
//! %<block acme>
//! \job{Example Corp}{2024--2025}
//! %<slot acme.summary>
//! Built the billing service.
//! %</slot>
//! %</block>
//! ```

use std::collections::{BTreeMap, BTreeSet};

use dodai::{Error, Result};

/// A part of the source between two slot borders.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece<'a> {
    /// Kept as it is.
    Fixed(&'a str),
    Slot {
        name: &'a str,
        /// Its text in the master, with the line end.
        text: &'a str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part<'a> {
    Loose(Vec<Piece<'a>>),
    Block {
        name: &'a str,
        pieces: Vec<Piece<'a>>,
    },
}

/// A master, split at its markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template<'a> {
    parts: Vec<Part<'a>>,
}

enum Marker<'a> {
    Open(&'a str, &'a str),
    Close(&'a str),
}

impl<'a> Template<'a> {
    /// Reads the markers. Each stands on a line of its own.
    pub fn parse(source: &'a str) -> Result<Self> {
        let mut parts = Vec::new();
        let mut pieces = Vec::new();
        let mut block: Option<&str> = None;
        let mut slot: Option<(&str, usize)> = None;
        let mut slots = BTreeSet::new();
        let mut blocks = BTreeSet::new();
        // What is before this has been put into a piece.
        let mut done = 0;
        let mut at = 0;
        for (index, line) in source.split_inclusive('\n').enumerate() {
            let (start, end) = (at, at + line.len());
            at = end;
            let wrong = |what: &str| {
                Error::invalid_input(
                    "source",
                    format!("the marker in line {} of `source` {what}", index + 1),
                )
                .with_hint(
                    "Markers are `%<block name>`, `%</block>`, `%<slot name>` and `%</slot>`, \
                     each on a line of its own.",
                )
            };
            let Some(marker) = marker(line) else { continue };
            let text = |from: usize, to: usize| source.get(from..to).unwrap_or_default();
            match marker.ok_or_else(|| wrong("is not a known one"))? {
                Marker::Open("slot", name) => {
                    if slot.is_some() {
                        return Err(wrong("opens a slot inside a slot"));
                    }
                    if !slots.insert(name) {
                        return Err(wrong("repeats the name of a slot"));
                    }
                    pieces.push(Piece::Fixed(text(done, end)));
                    (done, slot) = (end, Some((name, end)));
                }
                Marker::Close("slot") => {
                    let Some((name, from)) = slot.take() else {
                        return Err(wrong("closes a slot that is not open"));
                    };
                    pieces.push(Piece::Slot {
                        name,
                        text: text(from, start),
                    });
                    done = start;
                }
                _ if slot.is_some() => return Err(wrong("is inside a slot")),
                Marker::Open(_, name) => {
                    if block.is_some() {
                        return Err(wrong("opens a block inside a block"));
                    }
                    if !blocks.insert(name) {
                        return Err(wrong("repeats the name of a block"));
                    }
                    pieces.push(Piece::Fixed(text(done, start)));
                    parts.push(Part::Loose(std::mem::take(&mut pieces)));
                    (done, block) = (start, Some(name));
                }
                Marker::Close(_) => {
                    let Some(name) = block.take() else {
                        return Err(wrong("closes a block that is not open"));
                    };
                    pieces.push(Piece::Fixed(text(done, end)));
                    let pieces = std::mem::take(&mut pieces);
                    parts.push(Part::Block { name, pieces });
                    done = end;
                }
            }
        }
        if slot.is_some() || block.is_some() {
            return Err(Error::invalid_input(
                "source",
                "`source` ends inside a slot or block",
            ));
        }
        pieces.push(Piece::Fixed(source.get(done..).unwrap_or_default()));
        parts.push(Part::Loose(pieces));
        Ok(Self { parts })
    }

    /// The slots with their text in the master, in order.
    pub fn slots(&self) -> Vec<(&'a str, &'a str)> {
        self.parts
            .iter()
            .flat_map(|part| match part {
                Part::Loose(pieces) | Part::Block { pieces, .. } => pieces,
            })
            .filter_map(|piece| match piece {
                Piece::Slot { name, text } => Some((*name, text.trim_end_matches(['\r', '\n']))),
                Piece::Fixed(_) => None,
            })
            .collect()
    }

    /// The names of the blocks, in order.
    pub fn blocks(&self) -> Vec<&'a str> {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Block { name, .. } => Some(*name),
                Part::Loose(_) => None,
            })
            .collect()
    }

    /// The master with these texts in its slots and these blocks, in this order. Blocks change
    /// places only with those next to them, so that none leaves its section.
    pub fn fill(
        &self,
        slots: &BTreeMap<String, String>,
        blocks: Option<&[String]>,
    ) -> Result<String> {
        let known_slots: Vec<_> = self.slots().into_iter().map(|(name, _)| name).collect();
        if slots
            .keys()
            .any(|name| !known_slots.contains(&name.as_str()))
        {
            return Err(unknown("slots", "a slot", &known_slots));
        }
        let known_blocks = self.blocks();
        let order: Vec<&str> = match blocks {
            None => known_blocks.clone(),
            Some(blocks) => blocks.iter().map(String::as_str).collect(),
        };
        if order.iter().any(|name| !known_blocks.contains(name)) {
            return Err(unknown("blocks", "a block", &known_blocks));
        }
        if order.iter().collect::<BTreeSet<_>>().len() != order.len() {
            return Err(Error::invalid_input(
                "blocks",
                "`blocks` names a block more than once",
            ));
        }

        let mut filled = Filled {
            slots,
            unused: slots.keys().cloned().collect(),
            out: String::new(),
        };
        let mut rest = self.parts.as_slice();
        while let Some((part, after)) = rest.split_first() {
            rest = after;
            let Part::Block { .. } = part else {
                if let Part::Loose(pieces) = part {
                    filled.add(pieces);
                }
                continue;
            };
            // A run: blocks with nothing but blank text between them.
            let mut run = vec![part];
            let mut gaps = Vec::new();
            while let Some((gap, after_gap)) = rest.split_first()
                && let Some((next @ Part::Block { .. }, after)) = after_gap.split_first()
                && let Some(blank) = blank(gap)
            {
                gaps.push(blank);
                run.push(next);
                rest = after;
            }
            let mut gaps = gaps.into_iter();
            let mut is_first = true;
            for wanted in &order {
                for part in &run {
                    if let Part::Block { name, pieces } = part
                        && name == wanted
                    {
                        if !is_first {
                            filled.out.push_str(gaps.next().unwrap_or_default());
                        }
                        is_first = false;
                        filled.add(pieces);
                    }
                }
            }
        }
        if !filled.unused.is_empty() {
            return Err(Error::invalid_input(
                "slots",
                "`slots` has a text for a slot in a block that `blocks` leaves out",
            ));
        }
        Ok(filled.out)
    }
}

struct Filled<'a> {
    slots: &'a BTreeMap<String, String>,
    unused: BTreeSet<String>,
    out: String,
}

impl Filled<'_> {
    fn add(&mut self, pieces: &[Piece<'_>]) {
        for piece in pieces {
            match piece {
                Piece::Fixed(text) => self.out.push_str(text),
                Piece::Slot { name, text } => match self.slots.get(*name) {
                    None => self.out.push_str(text),
                    Some(text) => {
                        self.unused.remove(*name);
                        let text = escape(text);
                        if !text.is_empty() {
                            // A group, so that no command before it reads the text as its option.
                            self.out.push('{');
                            self.out.push_str(&text);
                            self.out.push_str("}\n");
                        }
                    }
                },
            }
        }
    }
}

fn blank<'a>(part: &Part<'a>) -> Option<&'a str> {
    match part {
        Part::Loose(pieces) => match pieces.as_slice() {
            [Piece::Fixed(text)] if text.trim().is_empty() => Some(text),
            _ => None,
        },
        Part::Block { .. } => None,
    }
}

fn unknown(field: &str, what: &str, known: &[&str]) -> Error {
    Error::invalid_input(
        field,
        format!("`{field}` names {what} that the master does not have"),
    )
    .with_detail("known", known)
}

/// `None` for a line that is no marker, `Some(None)` for one that only looks like it.
fn marker(line: &str) -> Option<Option<Marker<'_>>> {
    let line = line.trim();
    let inside = line.strip_prefix("%<")?;
    let Some(inside) = inside.strip_suffix('>') else {
        return Some(None);
    };
    Some(match inside {
        "/slot" => Some(Marker::Close("slot")),
        "/block" => Some(Marker::Close("block")),
        _ => inside
            .split_once(' ')
            .filter(|(kind, name)| matches!(*kind, "slot" | "block") && is_name(name))
            .map(|(kind, name)| Marker::Open(kind, name)),
    })
}

fn is_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

/// A text as LaTeX that prints it. Only `**bold**` and `*italic*` within a line have a meaning.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut is_blank = false;
    for (index, line) in text.trim().split('\n').enumerate() {
        let line = line.trim_end();
        if index > 0 && !is_blank {
            out.push('\n');
        }
        // An empty line would end many commands in the middle of their argument.
        if line.is_empty() && !is_blank && index > 0 {
            out.push_str("\\endgraf\n");
        }
        is_blank = line.is_empty();
        inline(line, &mut out);
    }
    out
}

fn inline(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        let marked = [("**", "\\textbf{"), ("*", "\\textit{")]
            .into_iter()
            .find_map(|(mark, command)| {
                let (inside, after) = rest.strip_prefix(mark)?.split_once(mark)?;
                let is_marked =
                    !inside.is_empty() && !inside.starts_with([' ', '*']) && !inside.ends_with(' ');
                is_marked.then_some((command, inside, after))
            });
        if let Some((command, inside, after)) = marked {
            out.push_str(command);
            inline(inside, out);
            out.push('}');
            rest = after;
            continue;
        }
        match c {
            '\\' => out.push_str("\\textbackslash{}"),
            '{' | '}' | '$' | '&' | '#' | '_' | '%' => {
                out.push('\\');
                out.push(c);
            }
            '^' => out.push_str("\\textasciicircum{}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '<' => out.push_str("\\textless{}"),
            '>' => out.push_str("\\textgreater{}"),
            '|' => out.push_str("\\textbar{}"),
            // Two of them would become a dash, and a quote after `?` or `!` another mark.
            '-' if rest.starts_with("--") => out.push_str("-{}"),
            '`' => out.push_str("{`}"),
            // Some languages of `babel` give it a meaning.
            '"' => out.push_str("{\\char34}"),
            // After `\item` or `\\` these would be an argument.
            '[' | ']' | '*' => {
                out.push('{');
                out.push(c);
                out.push('}');
            }
            _ => out.push(c),
        }
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "\\documentclass{article}\n\
        \\begin{document}\n\
        %<slot intro>\nI build things.\n%</slot>\n\
        \\section{Work}\n\
        %<block acme>\n\\job{Acme}\n%<slot acme.text>\nOld text.\n%</slot>\n%</block>\n\
        \n\
        %<block beta>\n\\job{Beta}\n%</block>\n\
        \\section{Skills}\n\
        %<block rust>\nRust\n%</block>\n\
        \\end{document}\n";

    fn slots(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    fn fill(texts: &[(&str, &str)], blocks: Option<&[&str]>) -> Result<String> {
        let blocks: Option<Vec<String>> =
            blocks.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
        Template::parse(MASTER)?.fill(&slots(texts), blocks.as_deref())
    }

    #[test]
    fn nothing_filled_in_is_the_master() {
        assert_eq!(fill(&[], None).unwrap(), MASTER);
        let windows = MASTER.replace('\n', "\r\n");
        let template = Template::parse(&windows).unwrap();
        assert_eq!(template.fill(&BTreeMap::new(), None).unwrap(), windows);
        assert_eq!(template.slots()[0], ("intro", "I build things."));
        for plain in ["", "no markers", "a\n\nb"] {
            let template = Template::parse(plain).unwrap();
            assert_eq!(template.fill(&BTreeMap::new(), None).unwrap(), plain);
        }
    }

    #[test]
    fn only_the_slot_changes() {
        let filled = fill(&[("acme.text", "New: 100 % \\input{x}")], None).unwrap();
        let expected = MASTER.replace("Old text.", "{New: 100 \\% \\textbackslash{}input\\{x\\}}");
        assert_eq!(filled, expected);
        let filled = fill(&[("intro", "")], None).unwrap();
        assert_eq!(filled, MASTER.replace("I build things.\n", ""));
    }

    #[test]
    fn blocks_move_among_their_neighbours_only() {
        let filled = fill(&[], Some(&["rust", "beta", "acme"])).unwrap();
        let at = |text: &str| filled.find(text).unwrap();
        assert!(at("{Beta}") < at("{Acme}") && at("{Acme}") < at("{Skills}"));
        assert!(at("{Skills}") < at("\nRust"));
        assert_eq!(filled.len(), MASTER.len());

        let filled = fill(&[], Some(&["beta"])).unwrap();
        assert!(!filled.contains("{Acme}") && !filled.contains("\nRust"));
        assert!(filled.contains("{Work}\n%<block beta>"));
        assert!(filled.contains("{Skills}\n\\end{document}"));
    }

    #[test]
    fn wrong_names_are_refused_without_repeating_them() {
        for error in [
            fill(&[("SECRET", "x")], None).unwrap_err(),
            fill(&[], Some(&["SECRET"])).unwrap_err(),
        ] {
            assert!(!format!("{error:?}").contains("SECRET"));
            assert!(error.details().contains_key("known"));
        }
        assert!(fill(&[], Some(&["beta", "beta"])).is_err());
        assert!(fill(&[("acme.text", "x")], Some(&["beta"])).is_err());
    }

    #[test]
    fn broken_markers_are_refused() {
        for source in [
            "%<slot a>\n",
            "%<block a>\n",
            "%</slot>\n",
            "%</block>\n",
            "%<slot a>\n%<slot b>\n%</slot>\n%</slot>\n",
            "%<slot a>\n%<block b>\n%</block>\n%</slot>\n",
            "%<slot a>\n%</slot>\n%<slot a>\n%</slot>\n",
            "%<block a>\n%</block>\n%<block a>\n%</block>\n",
            "%<slot A B>\n%</slot>\n",
            "%<slots a>\n",
            "%<slot a\n",
        ] {
            assert!(Template::parse(source).is_err(), "{source}");
        }
        // An ordinary comment is none.
        assert!(Template::parse("% <slot a>\n%% x\ntext %<slot a>\n").is_ok());
    }

    #[test]
    fn every_special_character_is_printed() {
        assert_eq!(
            escape("\\ { } $ & # _ % ^ ~ < > | \" [ ]"),
            "\\textbackslash{} \\{ \\} \\$ \\& \\# \\_ \\% \\textasciicircum{} \\textasciitilde{} \
             \\textless{} \\textgreater{} \\textbar{} {\\char34} {[} {]}"
        );
        assert_eq!(escape("a\n\n \n\nb -- ?`c\n"), "a\n\\endgraf\nb -{}- ?{`}c");
        assert_eq!(
            escape("%</slot>\n\\end{document}"),
            "\\%\\textless{}/slot\\textgreater{}\n\\textbackslash{}end\\{document\\}"
        );
    }

    #[test]
    fn bold_and_italic_are_the_only_markup() {
        for (text, latex) in [
            ("a **b** c", "a \\textbf{b} c"),
            ("a *b* c", "a \\textit{b} c"),
            ("**a *b* c**", "\\textbf{a \\textit{b} c}"),
            ("**a_b}**", "\\textbf{a\\_b\\}}"),
            ("2 * 3 * 4", "2 {*} 3 {*} 4"),
            ("**open", "{*}{*}open"),
            ("*a\nb*", "{*}a\nb{*}"),
            ("****", "{*}{*}{*}{*}"),
        ] {
            assert_eq!(escape(text), latex, "{text}");
        }
    }
}
