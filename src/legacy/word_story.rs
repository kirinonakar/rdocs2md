use super::*;
use std::{collections::hash_map::Entry, ops::Range};

pub(super) struct WordText<'a, 'b> {
    data: &'b [u8],
    descriptors: &'b [u8],
    positions: &'b [[u8; 4]],
    formatting: &'a WordFormatting<'b>,
    paps: &'a [WordPap],
}

impl<'a, 'b> WordText<'a, 'b> {
    pub fn new(
        data: &'b [u8],
        plc: &'b [u8],
        formatting: &'a WordFormatting<'b>,
        paps: &'a [WordPap],
    ) -> Result<Self> {
        let count = (plc.len() - 4) / 12 + 1;
        let (positions, descriptors) = plc.split_at(count * 4);
        let positions = positions.as_chunks::<4>().0;
        if positions.first() != Some(&[0; 4])
            || positions
                .windows(2)
                .any(|p| u32::from_le_bytes(p[0]) > u32::from_le_bytes(p[1]))
        {
            return Err("unsorted Word piece table".into());
        }
        Ok(Self {
            data,
            descriptors,
            positions,
            formatting,
            paps,
        })
    }

    pub fn walk(
        &self,
        range: Range<usize>,
        bytes: &mut usize,
        mut visit: impl FnMut(usize, char, Option<&'a WordPap>, u16, &Style) -> Result<bool>,
    ) -> Result<()> {
        let cp = |n: &[u8; 4]| u32::from_le_bytes(*n) as usize;
        if range.is_empty() {
            return Ok(());
        }
        if self.positions.last().is_none_or(|end| cp(end) < range.end) {
            return Err("incomplete Word text piece table".into());
        }
        let first = self
            .positions
            .partition_point(|n| cp(n) <= range.start)
            .saturating_sub(1);
        for (piece, pair) in self.positions.windows(2).enumerate().skip(first) {
            crate::limits::check_request()?;
            let piece_start = cp(&pair[0]);
            if piece_start >= range.end {
                break;
            }
            let start = piece_start.max(range.start);
            let end = cp(&pair[1]).min(range.end);
            if start >= end {
                continue;
            }
            let fc = u32le(self.descriptors, piece * 8 + 2)?;
            let prm = u16le(self.descriptors, piece * 8 + 6)?;
            let compressed = fc & 0x40000000 != 0;
            let stride = if compressed { 1 } else { 2 };
            let mut offset = (fc & 0x3fffffff) as usize / if compressed { 2 } else { 1 };
            offset += (start - piece_start) * stride;
            let data = self
                .data
                .get(offset..offset + (end - start) * stride)
                .ok_or("Word piece out of bounds")?;
            let text = if compressed {
                encoding_rs::WINDOWS_1252.decode(data).0
            } else {
                Cow::Owned(utf16(data)?)
            };
            *bytes += text.len();
            if *bytes > PART_LIMIT {
                return Err("Word text exceeds limit".into());
            }
            let mut pos = start;
            let mut run_style = None;
            for (i, c) in text.chars().enumerate() {
                if i % 4096 == 0 {
                    crate::limits::check_request()?;
                }
                let pap = word_pap_at(self.paps, offset);
                let key = (pap.map_or(0, |p| p.style), self.formatting.index_at(offset));
                if run_style
                    .as_ref()
                    .is_none_or(|(current, _)| *current != key)
                {
                    run_style = Some((key, self.formatting.resolve(key.0, key.1, prm)));
                }
                let style = run_style.as_ref().unwrap().1.for_char(c);
                offset += c.len_utf16() * stride;
                pos += c.len_utf16();
                if !visit(pos, c, pap, prm, style)? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

pub(super) struct WordStory<'a> {
    fields: Vec<bool>,
    line: Vec<Run>,
    line_pap: Option<&'a WordPap>,
    line_prm: u16,
    tables: WordTables,
}

impl<'a> WordStory<'a> {
    pub fn new(ttp: bool) -> Self {
        Self {
            fields: Vec::new(),
            line: Vec::new(),
            line_pap: None,
            line_prm: 0,
            tables: WordTables {
                ttp,
                ..WordTables::default()
            },
        }
    }

    pub fn visible(&mut self, c: char) -> Result<bool> {
        match c {
            '\u{13}' => {
                if self.fields.len() > 64 {
                    return Err("excessive Word field depth".into());
                }
                self.fields.push(false);
            }
            '\u{14}' => {
                if let Some(field) = self.fields.last_mut() {
                    *field = true
                }
            }
            '\u{15}' => {
                self.fields.pop();
            }
            _ => return Ok(!self.fields.contains(&false)),
        }
        Ok(false)
    }

    fn flush_line(
        &mut self,
        section: &mut Section,
        next_list: &mut impl FnMut(Option<&'a WordPap>, u16) -> Option<WordListItem>,
    ) {
        let pap = self.line_pap.take();
        if !self.line.is_empty() {
            word_paragraph(
                section,
                std::mem::take(&mut self.line),
                pap,
                next_list(pap, self.line_prm),
            );
        }
    }

    pub fn push(
        &mut self,
        section: &mut Section,
        c: char,
        pap: Option<&'a WordPap>,
        prm: u16,
        style: &Style,
        next_list: &mut impl FnMut(Option<&'a WordPap>, u16) -> Option<WordListItem>,
    ) {
        if self.tables.enter_table(pap) {
            self.flush_line(section, next_list);
            if matches!(c, '\r' | '\u{7}') && !pap.is_some_and(|p| p.ttp || p.inner_ttp) {
                next_list(pap, prm);
            }
            self.tables.push(c, pap, style);
            return;
        }
        section.blocks.extend(self.tables.finish());
        self.line_pap = pap.or(self.line_pap);
        self.line_prm = prm;
        match c {
            '\r' | '\u{7}' => {
                let pap = self.line_pap.take();
                word_paragraph(
                    section,
                    std::mem::take(&mut self.line),
                    pap,
                    next_list(pap, prm),
                );
            }
            '\u{b}' | '\u{c}' => word_push_char(&mut self.line, '\n', style),
            '\t' => word_push_char(&mut self.line, '\t', style),
            _ if !c.is_control() => word_push_char(&mut self.line, c, style),
            _ => {}
        }
    }

    pub fn finish(
        &mut self,
        section: &mut Section,
        next_list: &mut impl FnMut(Option<&'a WordPap>, u16) -> Option<WordListItem>,
    ) {
        section.blocks.extend(self.tables.finish());
        self.flush_line(section, next_list);
    }
}

#[derive(Default)]
pub(super) struct PageStories {
    cache: HashMap<Range<usize>, Vec<Block>>,
    decoded: usize,
    copied: usize,
}

impl PageStories {
    pub fn read_ranges(sections: &mut [WordSection], cp_bytes: &[u8], start: usize, len: usize) {
        let cps = cp_bytes.as_chunks::<4>().0;
        let cp = |i| {
            cps.get(i)
                .map(|b: &[u8; 4]| u32::from_le_bytes(*b) as usize)
        };
        let mut inherited: [Option<Range<usize>>; 6] = Default::default();
        for (i, section) in sections.iter_mut().enumerate() {
            for (slot, previous) in inherited.iter_mut().enumerate() {
                let index = 6 + i * 6 + slot;
                if index + 2 >= cps.len() {
                    break;
                }
                if let (Some(a), Some(b)) = (cp(index), cp(index + 1))
                    && a < b
                    && b <= len
                {
                    // A nonempty story ends with a guard CR, separate from its content.
                    *previous = Some(start + a..start + b - 1);
                }
            }
            section.stories.clone_from(&inherited);
        }
    }

    fn part(
        &mut self,
        text: &WordText<'_, '_>,
        range: Range<usize>,
        ttp: bool,
    ) -> Result<Vec<Block>> {
        let length = range.len();
        if self.copied.saturating_add(length) > PART_LIMIT {
            return Err("Word page part expansion exceeds limit".into());
        }
        let blocks = match self.cache.entry(range.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let mut section = Section::default();
                let mut story = WordStory::new(ttp);
                text.walk(range, &mut self.decoded, |_, c, pap, prm, style| {
                    if story.visible(c)? {
                        story.push(&mut section, c, pap, prm, style, &mut |_, _| None);
                    }
                    Ok(true)
                })?;
                story.finish(&mut section, &mut |_, _| None);
                entry.insert(section.blocks)
            }
        };
        self.copied += length;
        Ok(blocks.clone())
    }

    pub fn attach(
        &mut self,
        section: &mut Section,
        settings: &WordSection,
        slot: usize,
        text: &WordText<'_, '_>,
        ttp: bool,
    ) -> Result<bool> {
        let slots = match slot {
            0 => [1, 3],
            1 => [0, 2],
            _ => [4, 5],
        };
        let variant = ["default", "even", "first"][slot];
        let mut parts = [Vec::new(), Vec::new()];
        let mut incomplete = false;
        for (i, kind) in ["header", "footer"].into_iter().enumerate() {
            let Some(range) = settings.stories[slots[i]].clone() else {
                continue;
            };
            match self.part(text, range, ttp) {
                Ok(blocks) => parts[i] = blocks,
                Err(_) => {
                    crate::limits::check_request()?;
                    incomplete = true;
                    continue;
                }
            }
            for block in &mut parts[i] {
                if let Block::Paragraph { properties, .. } = block {
                    properties.insert("role".into(), kind.into());
                    properties.insert("variant".into(), variant.into());
                }
            }
        }
        let [mut header, footer] = parts;
        if !header.is_empty() || !footer.is_empty() {
            section.word_page_parts = Some(WordPageParts {
                header: header.len(),
                footer: footer.len(),
                offsets: settings.offsets,
                variant,
            });
            header.append(&mut section.blocks);
            header.extend(footer);
            section.blocks = header;
        }
        Ok(incomplete)
    }
}
