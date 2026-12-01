pub mod batch;
mod epub;
mod flow;
mod formatting;
mod hwp3;
mod latex;
mod legacy;
pub mod limits;
mod math;
pub mod mcp;
pub mod model;
mod office;
pub mod output;
mod package;
pub mod parallel;
mod pdf;
mod raster;
pub mod render;
mod rtf;
pub mod search;
mod sheets;
mod structure;
mod visibility;
mod xls;
use model::*;
use std::{fs::File, io::Read, path::Path};

pub fn recover_document<T>(
    action: impl FnOnce() -> Result<T> + std::panic::UnwindSafe,
) -> Result<T> {
    std::panic::catch_unwind(action).unwrap_or_else(|_| Err("document processing panicked".into()))
}
pub fn load(path: &Path, images: bool) -> Result<Document> {
    load_sheets(path, images, None, &[])
}

pub fn load_range(path: &Path, images: bool, range: Option<&str>) -> Result<Document> {
    load_sheets(path, images, range, &[])
}

/// Load a document and apply any sheet selectors to XLS and XLSX workbooks.
pub fn load_sheets(
    path: &Path,
    images: bool,
    range: Option<&str>,
    sheets: &[String],
) -> Result<Document> {
    load_sheets_with_layout(path, images, false, range, sheets)
}

/// Load a document with optional visual layout data for HTML rendering.
pub fn load_sheets_with_layout(
    path: &Path,
    images: bool,
    preserve_layout: bool,
    range: Option<&str>,
    sheets: &[String],
) -> Result<Document> {
    limits::check_request()?;
    let range = range.map(SectionRange::parse).transpose()?;
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let m = f.metadata()?;
    if !m.is_file() || m.len() > FILE_LIMIT as u64 {
        return Err("input must be a regular file of at most 2 GiB".into());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(m.len() as usize)?;
    (&mut f).take(FILE_LIMIT as u64).read_to_end(&mut bytes)?;
    limits::check_request()?;
    if bytes.len() == FILE_LIMIT && f.read(&mut [0])? != 0 {
        return Err("file limit exceeded".into());
    }
    convert_selected(
        &bytes,
        images,
        preserve_layout,
        range.as_ref(),
        sheets,
        Some(path),
    )
}
pub fn convert(b: &[u8], images: bool) -> Result<Document> {
    convert_sheets(b, images, None, &[])
}

pub fn convert_range(b: &[u8], images: bool, range: Option<&str>) -> Result<Document> {
    convert_sheets(b, images, range, &[])
}

/// Convert in-memory bytes and apply any sheet selectors to XLS and XLSX workbooks.
pub fn convert_sheets(
    b: &[u8],
    images: bool,
    range: Option<&str>,
    sheets: &[String],
) -> Result<Document> {
    let range = range.map(SectionRange::parse).transpose()?;
    convert_selected(b, images, false, range.as_ref(), sheets, None)
}

fn convert_selected(
    b: &[u8],
    images: bool,
    preserve_layout: bool,
    range: Option<&SectionRange>,
    sheets: &[String],
    path: Option<&Path>,
) -> Result<Document> {
    if b.len() > FILE_LIMIT {
        return Err("document input exceeds 2 GiB".into());
    }
    let layout = images || preserve_layout;
    let mut d = if b.starts_with(b"%PDF-") {
        pdf::parse(b, images, layout, range)?
    } else if b.starts_with(b"{\\rtf") {
        rtf::parse(b, images, range)?
    } else if hwp3::matches(b) {
        if let Some(range) = range {
            range.validate(1)?;
        }
        hwp3::parse(b, images, layout, path)?
    } else if b.starts_with(b"PK\x03\x04") {
        office::package(b, images, layout, range)?
    } else if b.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        legacy::parse(b, images, layout, range)?
    } else if path
        .and_then(Path::extension)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("hwp"))
        && let Some(doc) = plain_text_hwp(b)
    {
        if let Some(range) = range {
            range.validate(1)?;
        }
        doc
    } else {
        return Err("unrecognized document signature".into());
    };
    limits::check_request()?;
    d.select_sheets(sheets)?;
    if d.sections.is_empty() {
        return Err(format!("{} contains no supported document sections", d.format).into());
    }
    visibility::annotate(&mut d);
    Ok(d)
}

fn plain_text_hwp(bytes: &[u8]) -> Option<Document> {
    if bytes.len() > PART_LIMIT {
        return None;
    }
    let (text, encoding) = if let Some(utf8) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        (std::str::from_utf8(utf8).ok()?.into(), "UTF-8")
    } else if let Ok(utf8) = std::str::from_utf8(bytes) {
        (utf8.into(), "UTF-8")
    } else {
        (
            encoding_rs::EUC_KR.decode_without_bom_handling_and_without_replacement(bytes)?,
            "CP949",
        )
    };
    if text.trim().is_empty()
        || text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
    {
        return None;
    }
    let mut doc = Document::new("txt");
    doc.metadata.insert("encoding".into(), encoding.into());
    let mut section = Section::new("section", "plain text");
    section.paragraph(if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.into_owned()
    });
    doc.sections.push(section);
    Some(doc)
}

pub const FORMATS: &[(&str, &str, &str)] = &[
    (
        "pdf",
        "Pages, font mappings, text origins, Form XObjects, simple columns and grids, outline titles as headings, JPEG and raster images as PNG",
        "No OCR, full vector math or irregular table recognition",
    ),
    (
        "hwp",
        "HWP 2.00 and 2.10 text and tables; HWP 3.x text, tables, vector drawings as SVG and positioned HTML pages; HWP 5 BodyText, Unicode paragraphs, tables and embedded raster pictures",
        "Legacy HWP picture encodings, advanced drawing effects and typography are partial; HWP 5 distribution-protected files and general vector drawings are unsupported",
    ),
    (
        "hwpx",
        "Spine sections, document-layout paper and margins, paragraph spacing and breaks, character properties, tables and image references",
        "Advanced equations, page masters and nested layout are partial",
    ),
    (
        "doc",
        "Word 97–2003 FIB, CLX pieces, styled main story, stored field results, section headers and footers at recorded page breaks, source paper and margins, and merged tables",
        "Automatic pagination, field recalculation, floating objects and other ancillary stories are partial",
    ),
    (
        "docx",
        "Sections, document-layout paper and margins, page breaks, headings, styled runs, numbering, links, tables, notes, comments and embedded images",
        "Tracked deletions are omitted with a warning; floating layout, vertical merges, headers and equations are partial",
    ),
    (
        "ppt",
        "Active edit chain, persisted slides, outline and shape text, and slide-relative text boxes in HTML",
        "No full graphical layout, group-relative placement, master styles, pictures or notes",
    ),
    (
        "pptx",
        "Presentation order, text boxes, tables, links, images, notes, cached chart data and HTML slide geometry with per-slide theme colors, basic shapes and charts",
        "Chart styles, complex charts, SmartArt, custom shapes, master styling and animations are partial",
    ),
    (
        "xls",
        "BIFF8 sheets, continued strings and formula caches, common dates, times and percentages, fonts and solid fills",
        "No older BIFF, expression reconstruction, drawing or full display formatting",
    ),
    (
        "xlsx",
        "Workbook order, sparse cells, shared strings, formulas with cached values, merge spans, themed cell colors, anchored pictures and charts with cached or referenced workbook data",
        "No calculation engine. Complex chart types and formatting revert to data tables when plotting is unavailable",
    ),
    (
        "odt",
        "Headings, inherited text styles, lists, links, tables, images and note text",
        "Page masters, complex tables and MathML typography are partial",
    ),
    (
        "ods",
        "Sheets, repeated rows and cells, spans, displayed text, typed values and formulas",
        "Repeat budgets apply, hidden layout and custom formats are partial",
    ),
    (
        "odp",
        "Slides, coordinate order, title frames, geometry, tables, images and notes",
        "No animations, rotated group transforms or full master styling",
    ),
    (
        "rtf",
        "Nested groups, code pages, Unicode, inline styles, fields, tables, raster pictures",
        "List definitions, color and font rendering and nested tables are partial",
    ),
    (
        "epub",
        "Spine order, NCX/nav metadata, XHTML, basic CSS, ruby, writing direction and images",
        "No DRM, browser layout, complex CSS or graphical SVG rendering",
    ),
];
pub fn support() -> serde_json::Value {
    serde_json::Value::Array(FORMATS.iter().map(|(f,s,l)|serde_json::json!({"format":f,"status":"partial","features":s,"limitations":l})).collect())
}
