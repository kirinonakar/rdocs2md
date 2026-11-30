use crate::{
    legacy::{u16le, u32le, utf16},
    model::*,
    sheets::{Grid, display_number, indexed_color, record_hidden_axis},
};
use std::collections::HashMap;

fn record(b: &[u8], i: usize) -> Result<(u16, &[u8])> {
    let n = u16le(b, i + 2)? as usize;
    Ok((
        u16le(b, i)?,
        b.get(i + 4..i + 4 + n).ok_or("truncated BIFF record")?,
    ))
}
// BIFF8 changes compression flags at CONTINUE boundaries inside character data only.
struct Segments<'a> {
    parts: Vec<&'a [u8]>,
    segment: usize,
    offset: usize,
}
impl Segments<'_> {
    fn next(&mut self) -> Result<u8> {
        while self
            .parts
            .get(self.segment)
            .is_some_and(|p| self.offset == p.len())
        {
            self.segment += 1;
            self.offset = 0
        }
        let b = *self
            .parts
            .get(self.segment)
            .and_then(|p| p.get(self.offset))
            .ok_or("truncated BIFF string")?;
        self.offset += 1;
        Ok(b)
    }
    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes([self.next()?, self.next()?]))
    }
    fn long(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes([
            self.next()?,
            self.next()?,
            self.next()?,
            self.next()?,
        ]))
    }
    fn string(&mut self) -> Result<String> {
        let len = self.word()? as usize;
        let flags = self.next()?;
        let mut wide = flags & 1 != 0;
        let runs = if flags & 8 != 0 {
            self.word()? as usize
        } else {
            0
        };
        let ext = if flags & 4 != 0 {
            self.long()? as usize
        } else {
            0
        };
        let mut v = Vec::new();
        for _ in 0..len {
            if self
                .parts
                .get(self.segment)
                .is_some_and(|p| self.offset == p.len())
            {
                wide = self.next()? & 1 != 0
            }
            v.push(if wide {
                self.word()?
            } else {
                self.next()? as u16
            })
        }
        for _ in 0..runs * 4 + ext {
            self.next()?;
        }
        Ok(String::from_utf16_lossy(&v))
    }
}
fn rk(v: i32) -> f64 {
    let n = if v & 2 != 0 {
        (v >> 2) as f64
    } else {
        f64::from_bits(((v as u32 & !3) as u64) << 32)
    };
    if v & 1 != 0 { n / 100. } else { n }
}
fn short_string(b: &[u8], n: usize, wide: bool) -> Result<String> {
    let bytes = b
        .get(..n * if wide { 2 } else { 1 })
        .ok_or("truncated BIFF sheet name")?;
    if wide {
        utf16(bytes)
    } else {
        Ok(bytes.iter().map(|c| char::from(*c)).collect())
    }
}
fn continued<'a>(
    first: &'a [u8],
    records: &mut std::iter::Peekable<impl Iterator<Item = Result<(u16, &'a [u8])>>>,
) -> Result<Segments<'a>> {
    let mut parts = vec![first];
    while matches!(records.peek(), Some(Ok((0x3c, _)))) {
        crate::limits::check_request()?;
        parts.push(records.next().expect("peeked BIFF record")?.1);
    }
    Ok(Segments {
        parts,
        segment: 0,
        offset: 0,
    })
}

fn worksheet_records(b: &[u8], mut offset: usize) -> impl Iterator<Item = Result<(u16, &[u8])>> {
    let mut depth = 0;
    let mut done = false;
    std::iter::from_fn(move || {
        while !done {
            let item = crate::limits::check_request().and_then(|_| record(b, offset));
            let Ok((kind, body)) = item else {
                done = true;
                return Some(item);
            };
            offset += 4 + body.len();
            match kind {
                0xa if depth == 0 => done = true,
                0xa => depth -= 1,
                0x809 => depth += 1,
                _ if depth == 0 => return Some(item),
                _ => {}
            }
        }
        None
    })
}

#[derive(Default)]
struct WorkbookStyles {
    epoch1904: bool,
    fonts: Vec<(u16, Style)>,
    formats: Vec<(usize, u16, Option<u16>)>,
    codes: HashMap<u16, String>,
    palette: Vec<String>,
}

impl WorkbookStyles {
    fn font(&mut self, v: &[u8]) -> Result<()> {
        if self.fonts.len() == 4 {
            self.fonts.push((0x7fff, Style::default()));
        }
        let name = v.get(16..).ok_or("truncated BIFF font")?;
        let flags = u16le(v, 2)?;
        self.fonts.push((
            u16le(v, 4)?,
            Style {
                bold: u16le(v, 6)? >= 700,
                italic: flags & 2 != 0,
                strike: flags & 8 != 0,
                underline: v[10] != 0,
                script: match u16le(v, 8)? {
                    1 => Some("sup".into()),
                    2 => Some("sub".into()),
                    _ => None,
                },
                font: Some(short_string(name, usize::from(v[14]), v[15] & 1 != 0)?),
                size: Some(format!("{}pt", f64::from(u16le(v, 0)?) / 20.)),
                ..Style::default()
            },
        ));
        Ok(())
    }

    fn color(&self, index: u16) -> Option<String> {
        usize::from(index)
            .checked_sub(8)
            .and_then(|i| self.palette.get(i).cloned())
            .or_else(|| indexed_color(usize::from(index)).map(str::to_owned))
    }

    fn cell(
        &self,
        format: u16,
        mut value: String,
        numeric: Option<f64>,
        mut props: Properties,
        text_budget: &mut usize,
    ) -> Result<Cell> {
        let mut font = Style::default();
        if let Some(&(index, number, fill)) = self.formats.get(usize::from(format)) {
            if let Some(display) = numeric.and_then(|n| display_number(n, number, self.epoch1904)) {
                props.insert("raw_value".into(), value);
                value = display;
            }
            if number != 0 {
                props.insert(
                    "number_format".into(),
                    self.codes
                        .get(&number)
                        .cloned()
                        .unwrap_or_else(|| number.to_string()),
                );
            }
            if let Some(color) = fill.and_then(|i| self.color(i)) {
                props.insert("background-color".into(), color);
            }
            if let Some((color, style)) = self.fonts.get(index) {
                font = style.clone();
                font.color = self.color(*color);
            }
        }
        *text_budget = text_budget.saturating_add(
            value.len()
                + props.values().map(String::len).sum::<usize>()
                + font.font.as_ref().map_or(0, String::len),
        );
        if *text_budget > PART_LIMIT {
            return Err("BIFF cell data expansion limit exceeded".into());
        }
        let mut cell = Cell::text(value);
        cell.runs[0].style = font;
        cell.properties = props;
        Ok(cell)
    }
}

fn error_value(value: u8) -> String {
    match value {
        0x00 => "#NULL!",
        0x07 => "#DIV/0!",
        0x0f => "#VALUE!",
        0x17 => "#REF!",
        0x1d => "#NAME?",
        0x24 => "#NUM!",
        0x2a => "#N/A",
        0x2b => "#GETTING_DATA",
        _ => return format!("#ERR({value})"),
    }
    .into()
}

fn formula_properties(value: &str) -> Properties {
    Properties::from([
        ("formula".into(), "BIFF expression".into()),
        ("cached_value".into(), value.into()),
    ])
}

pub fn parse(b: &[u8], range: Option<&SectionRange>) -> Result<Document> {
    let (typ, bof) = record(b, 0)?;
    if typ != 0x809 || u16le(bof, 0)? != 0x600 {
        return Err("only BIFF8 Excel 97–2003 workbooks are supported".into());
    }
    let mut sheets = Vec::new();
    let mut shared = Vec::new();
    let mut styles = WorkbookStyles::default();
    let mut i = 0;
    while i < b.len() {
        crate::limits::check_request()?;
        let (k, v) = record(b, i)?;
        i += v.len() + 4;
        match k {
            0xa => break,
            0x2f => return Err("encrypted XLS workbook is unsupported".into()),
            0x22 => styles.epoch1904 = u16le(v, 0)? != 0,
            0x31 => styles.font(v)?,
            0x41e => {
                let mut chunks = Segments {
                    parts: vec![v.get(2..).ok_or("truncated BIFF format")?],
                    segment: 0,
                    offset: 0,
                };
                styles.codes.insert(u16le(v, 0)?, chunks.string()?);
            }
            0xe0 => {
                let fill = if u32le(v, 14)? >> 26 == 1 {
                    Some(u16le(v, 18)? & 0x7f)
                } else {
                    None
                };
                styles
                    .formats
                    .push((u16le(v, 0)? as usize, u16le(v, 2)?, fill));
            }
            0x92 => {
                let count = usize::from(u16le(v, 0)?);
                let colors = v
                    .get(2..2 + count * 4)
                    .filter(|_| count <= 56)
                    .ok_or("invalid BIFF palette")?;
                styles.palette = colors
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|[r, g, b, _]| format!("#{r:02X}{g:02X}{b:02X}"))
                    .collect();
            }
            0x85 if v.get(5) == Some(&0) => {
                let name = short_string(
                    v.get(8..).ok_or("short BoundSheet")?,
                    v[6] as usize,
                    v[7] & 1 != 0,
                )?;
                sheets.push((u32le(v, 0)? as usize, name, v[4]));
            }
            0xfc => {
                let count = u32le(v, 4)? as usize;
                if count > CELL_LIMIT {
                    return Err("BIFF shared string limit exceeded".into());
                }
                let mut parts = vec![&v[8..]];
                while i + 4 <= b.len() {
                    let (k, c) = record(b, i)?;
                    if k != 0x3c {
                        break;
                    }
                    parts.push(c);
                    i += 4 + c.len()
                }
                let mut chunks = Segments {
                    parts,
                    segment: 0,
                    offset: 0,
                };
                for _ in 0..count {
                    shared.push(chunks.string()?);
                }
            }
            _ => {}
        }
    }
    let mut doc = Document::new("xls");
    let mut text_budget = 0usize;
    for index in section_indices(range, sheets.len())? {
        let (i, ref name, state) = sheets[index];
        let mut s = Section::new("sheet", format!("Workbook:{i}")).indexed(index);
        s.title = name.clone();
        if matches!(state & 3, 1 | 2) {
            s.properties.insert("hidden".into(), "true".into());
            s.properties.insert(
                "state".into(),
                if state & 3 == 2 {
                    "veryHidden"
                } else {
                    "hidden"
                }
                .into(),
            );
        }
        let mut grid = Grid::new();
        let (kind, bof) = record(b, i)?;
        if kind != 0x809 || u16le(bof, 2)? != 0x10 {
            return Err("invalid Excel worksheet substream".into());
        }
        let start = i + 4 + bof.len();
        let mut hidden_columns = Vec::new();
        let mut hidden_rows = Vec::new();
        for record in worksheet_records(b, start) {
            let (kind, v) = record?;
            match kind {
                0x2f => return Err("encrypted XLS workbook is unsupported".into()),
                0x7d if u16le(v, 8)? & 1 != 0 => {
                    let first = usize::from(u16le(v, 0)?);
                    let last = usize::from(u16le(v, 2)?).min(255);
                    if first <= last {
                        hidden_columns.push((first + 1, last + 1));
                    }
                }
                0x208 if u16le(v, 12)? & 0x20 != 0 => {
                    let row = usize::from(u16le(v, 0)?) + 1;
                    hidden_rows.push((row, row));
                }
                _ => {}
            }
        }
        grid.hidden_columns = SectionRange::from_spans(hidden_columns);
        grid.hidden_rows = SectionRange::from_spans(hidden_rows);
        record_hidden_axis(&mut s, "hidden_columns", &grid.hidden_columns);
        record_hidden_axis(&mut s, "hidden_rows", &grid.hidden_rows);
        let mut pending = None;
        let mut records = worksheet_records(b, start).peekable();
        while let Some(record) = records.next() {
            let (k, v) = record?;
            if k == 0x207 {
                if let Some((r, c, xf)) = pending.take() {
                    let value = continued(v, &mut records)?.string()?;
                    let props = formula_properties(&value);
                    grid.add(
                        r,
                        c,
                        styles.cell(xf, value, None, props, &mut text_budget)?,
                        &mut s,
                    )?
                }
                continue;
            }
            if !matches!(k, 0xfd | 0x203 | 0x27e | 0xbd | 0x205 | 0x204 | 0xd6 | 6) {
                continue;
            }
            pending = None;
            let r = u16le(v, 0)? as usize;
            let c = u16le(v, 2)? as usize;
            let xf = u16le(v, 4)?;
            let mut numeric = None;
            let value = match k {
                0xfd => {
                    let t = shared
                        .get(u32le(v, 6)? as usize)
                        .ok_or("invalid BIFF shared string index")?;
                    t.clone()
                }
                0x203 | 0x27e => {
                    let n = if k == 0x203 {
                        f64::from_le_bytes(v.get(6..14).ok_or("truncated BIFF number")?.try_into()?)
                    } else {
                        rk(u32le(v, 6)? as i32)
                    };
                    numeric = Some(n);
                    n.to_string()
                }
                0xbd => {
                    if v.len() < 12 || (v.len() - 6) % 6 != 0 {
                        return Err("invalid MULRK".into());
                    }
                    let entries = v[4..v.len() - 2].as_chunks::<6>().0;
                    if c + entries.len() > 256
                        || c + entries.len() - 1 != usize::from(u16le(v, v.len() - 2)?)
                    {
                        return Err("invalid MULRK column range".into());
                    }
                    for (n, entry) in entries.iter().enumerate() {
                        let number = rk(u32le(entry, 2)? as i32);
                        let cell = styles.cell(
                            u16le(entry, 0)?,
                            number.to_string(),
                            Some(number),
                            Properties::new(),
                            &mut text_budget,
                        )?;
                        grid.add(r, c + n, cell, &mut s)?
                    }
                    continue;
                }
                0x205 => {
                    if *v.get(7).ok_or("truncated BOOLERR")? != 0 {
                        error_value(v[6])
                    } else {
                        (v[6] != 0).to_string().to_uppercase()
                    }
                }
                0x204 | 0xd6 => continued(&v[6..], &mut records)?.string()?,
                _ => {
                    let v = v.get(6..14).ok_or("truncated formula cache")?;
                    if v[6..8] == [255, 255] {
                        match v[0] {
                            0 => {
                                pending = Some((r, c, xf));
                                continue;
                            }
                            1 => (v[2] != 0).to_string().to_uppercase(),
                            2 => error_value(v[2]),
                            _ => String::new(),
                        }
                    } else {
                        let n = f64::from_le_bytes(v.try_into()?);
                        numeric = Some(n);
                        n.to_string()
                    }
                }
            };
            let props = if k == 6 {
                formula_properties(&value)
            } else {
                Properties::new()
            };
            let cell = styles.cell(xf, value, numeric, props, &mut text_budget)?;
            grid.add(r, c, cell, &mut s)?;
        }
        grid.flush(&mut s);
        doc.sections.push(s)
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biff8_keeps_cell_styles_and_caches_after_nested_charts() {
        fn push(bytes: &mut Vec<u8>, kind: u16, data: &[u8]) {
            bytes.extend(kind.to_le_bytes());
            bytes.extend((data.len() as u16).to_le_bytes());
            bytes.extend(data);
        }
        let mut workbook = Vec::new();
        push(&mut workbook, 0x809, &[0, 6, 5, 0]);
        push(&mut workbook, 0x22, &[1, 0]);
        push(&mut workbook, 0x92, &[1, 0, 0x12, 0x34, 0x56, 0]);
        let mut font = [200, 0, 2, 0, 2, 0, 0xbc, 2, 0, 0, 0, 0, 0, 0, 4, 0].to_vec();
        font.extend(b"Test");
        push(&mut workbook, 0x31, &font);
        for number in [14u16, 10, 0] {
            let mut format = [0; 20];
            format[2..4].copy_from_slice(&number.to_le_bytes());
            format[14..18].copy_from_slice(&(1u32 << 26).to_le_bytes());
            format[18] = 8;
            push(&mut workbook, 0xe0, &format);
        }
        let offset = workbook.len() + 4;
        push(&mut workbook, 0x85, b"\0\0\0\0\0\0\x01\0A");
        push(&mut workbook, 0xa, &[]);
        let sheet_offset = workbook.len() as u32;
        workbook[offset..offset + 4].copy_from_slice(&sheet_offset.to_le_bytes());
        push(&mut workbook, 0x809, &[0, 6, 0x10, 0]);
        push(
            &mut workbook,
            0x203,
            &[&[0, 0, 0, 0, 0, 0][..], &1f64.to_le_bytes()].concat(),
        );
        push(&mut workbook, 0x809, &[0, 6, 0x20, 0]);
        push(&mut workbook, 0xa, &[]);
        push(
            &mut workbook,
            6,
            &[&[0, 0, 1, 0, 1, 0][..], &0.25f64.to_le_bytes()].concat(),
        );
        push(
            &mut workbook,
            6,
            &[0, 0, 2, 0, 2, 0, 0, 0, 0, 0, 0, 0, 255, 255],
        );
        push(&mut workbook, 0x207, &[3, 0, 0, b'A']);
        push(&mut workbook, 0x3c, &[1, 0x5c, 0xd5, b'B', 0]);
        push(&mut workbook, 0x205, &[0, 0, 3, 0, 2, 0, 7, 1]);
        push(&mut workbook, 0xa, &[]);

        let doc = parse(&workbook, None).unwrap();
        let Block::Table { rows } = &doc.sections[0].blocks[0] else {
            panic!("missing sheet data")
        };
        let row = &rows[0];
        assert_eq!(row[0].runs[0].text, "1904-01-02");
        assert_eq!(row[0].properties["raw_value"], "1");
        assert_eq!(row[0].properties["background-color"], "#123456");
        assert_eq!(row[0].runs[0].style.font.as_deref(), Some("Test"));
        assert_eq!(row[0].runs[0].style.color.as_deref(), Some("#FF0000"));
        assert!(row[0].runs[0].style.bold && row[0].runs[0].style.italic);
        assert_eq!(row[1].runs[0].text, "25.00%");
        assert_eq!(row[1].properties["cached_value"], "0.25");
        assert_eq!(row[2].runs[0].text, "A한B");
        assert_eq!(row[3].runs[0].text, "#DIV/0!");
    }
}
