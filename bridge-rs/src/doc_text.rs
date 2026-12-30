//! A document's words, for an agent that reads a file without tools of its own (shared_files.rs `read_sent_file`: a
//! shared agent's turns have no terminal, the family's agent no file tools at all): PDFs (pdf-extract), Word,
//! PowerPoint and OpenDocument text and slides (their XML inside the zip, read with quick-xml), Excel and Calc
//! spreadsheets (calamine), and plain text formats. All pure Rust, nothing sent anywhere, each read bounded in time.
//!
//! No Python counterpart.

use std::borrow::Cow;
use std::io::{Cursor, Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};

/// What reading gave.
#[derive(Debug, PartialEq)]
pub enum Read {
    Text(String),
    /// A file of a known kind with no words in it (a scanned PDF).
    NoText,
    /// A kind this can't read.
    Unreadable,
    /// The document exceeded a resource limit. Never return partial text.
    Limit,
}

/// A text file read at most.
const TEXT_FILE_MAX: u64 = 2 * 1024 * 1024;
pub(crate) const INPUT_MAX: u64 = crate::config::DEFAULT_UPLOAD_MB * 1024 * 1024;
const EXPANDED_MAX: u64 = 32 * 1024 * 1024;
const OUTPUT_MAX: usize = 8 * 1024 * 1024;
const ROWS_MAX: usize = 2000;
const CELLS_MAX: usize = 250_000;
/// Said under a sheet read in part: a total made from it would be wrong.
const SHEET_CUT: &str = "[This sheet goes on: the rows after these are not here. No total of the whole sheet from them.]\n";
const TIMEOUT_SECONDS: u32 = 20;
pub(crate) const LIMIT_MESSAGE: &str = "Document exceeds the reading limits.";

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// The kinds read, by extension (or the MIME type for a PDF or a text).
pub fn document_text(path: &Path, name: &str, mime: &str) -> Read {
    extract(
        path,
        name,
        mime,
        |p| {
            let mut bytes = Vec::new();
            std::fs::File::open(p).ok()?.take(INPUT_MAX + 1).read_to_end(&mut bytes).ok()?;
            Some(bytes)
        },
        |p, ext| text_file(p, ext, mime),
    )
}

/// Drive already owns the download. Move it into the bounded reader without a disk round trip.
pub(crate) fn document_bytes(bytes: Vec<u8>, name: &str, mime: &str) -> Read {
    extract(bytes, name, mime, Some, |bytes, ext| {
        text_bytes(&bytes[..bytes.len().min(TEXT_FILE_MAX as usize)], ext, mime)
    })
}

fn extract<T>(
    source: T,
    name: &str,
    mime: &str,
    read: impl FnOnce(T) -> Option<Vec<u8>>,
    text: impl FnOnce(T, &str) -> Read,
) -> Read {
    let ext = extension(name);
    let Some(format) = format_of(&ext, mime) else {
        return if is_text(&ext, mime) { text(source, &ext) } else { Read::Unreadable };
    };
    let Some(bytes) = read(source) else { return Read::Unreadable };
    if bytes.len() as u64 > INPUT_MAX {
        return Read::Limit;
    }
    // Unit tests exercise the parsers directly. The release black-box suite exercises the worker.
    let result = if cfg!(test) { parse(&bytes, format) } else { isolated(&bytes, format) };
    match result {
        Ok(text) if !text.trim().is_empty() => Read::Text(squeeze(&text)),
        Ok(_) => Read::NoText,
        Err(error) => error,
    }
}

fn format_of<'a>(ext: &'a str, mime: &str) -> Option<&'a str> {
    Some(match ext {
        _ if ext == "pdf" || mime == "application/pdf" => "pdf",
        "docx" | "docm" | "dotx" => "docx",
        "pptx" | "pptm" | "ppsx" => "pptx",
        "odt" | "odp" | "ott" => "odf",
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => ext,
        _ => return None,
    })
}

/// A document by its name: its words are read here, never the file as a text or a picture.
pub(crate) fn is_document(name: &str) -> bool {
    format_of(&extension(name.trim()), "").is_some()
}

fn is_text(ext: &str, mime: &str) -> bool {
    mime.starts_with("text/")
        || ["txt", "md", "markdown", "csv", "tsv", "json", "xml", "html", "htm", "eml", "ics", "vcf", "log", "rtf"]
            .contains(&ext)
}

fn text_file(path: &Path, ext: &str, mime: &str) -> Read {
    let Ok(file) = std::fs::File::open(path) else { return Read::Unreadable };
    let mut bytes = Vec::new();
    if file.take(TEXT_FILE_MAX).read_to_end(&mut bytes).is_err() {
        return Read::Unreadable;
    }
    text_bytes(&bytes, ext, mime)
}

fn text_bytes(bytes: &[u8], ext: &str, mime: &str) -> Read {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let text =
        if ["html", "htm"].contains(&ext) || mime == "text/html" { crate::mailbox::html_text(&text) } else { text };
    if text.trim().is_empty() {
        Read::NoText
    } else {
        Read::Text(squeeze(&text))
    }
}

/// A short-lived copy of the bridge, with no config, environment or file paths. An eager
/// parser (notably legacy XLS and ODS) can exhaust its own budget without taking down the bridge.
/// One at a time: each may take 256 MB.
fn isolated(bytes: &[u8], format: &str) -> Result<String, Read> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut child = Command::new(std::env::current_exe().map_err(|_| Read::Unreadable)?)
        .args(["--read-document", format])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Read::Unreadable)?;
    let sent = child.stdin.take().unwrap().write_all(bytes);
    let output = child.wait_with_output().map_err(|_| Read::Unreadable)?;
    match output.status.code() {
        Some(0) if sent.is_ok() => String::from_utf8(output.stdout).map_err(|_| Read::Unreadable),
        Some(1) => Err(Read::Unreadable),
        _ => Err(Read::Limit),
    }
}

/// Internal CLI entry point, before starting the runtime. Enforce elapsed time even inside
/// library code. On Linux, cap the whole address space, including allocations before cell iteration.
pub fn worker(format: &str) -> i32 {
    // SAFETY: this is a fresh single-threaded worker. No signal handler calls into Rust.
    unsafe {
        libc::alarm(TIMEOUT_SECONDS);
        let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        libc::setrlimit(libc::RLIMIT_CORE, &zero);
        #[cfg(target_os = "linux")]
        {
            let memory = 256 * 1024 * 1024;
            let limit = libc::rlimit { rlim_cur: memory, rlim_max: memory };
            if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                return 2;
            }
        }
    }
    let mut bytes = Vec::new();
    if std::io::stdin().take(INPUT_MAX + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > INPUT_MAX {
        return 2;
    }
    match parse(&bytes, format) {
        Ok(text) if std::io::stdout().write_all(text.as_bytes()).is_ok() => 0,
        Err(Read::Unreadable) => 1,
        _ => 2,
    }
}

fn parse(bytes: &[u8], format: &str) -> Result<String, Read> {
    let text = match format {
        "pdf" => pdf_extract::extract_text_from_mem(bytes).ok(),
        "docx" => docx(&check_archive(bytes, EXPANDED_MAX)?),
        "pptx" => pptx(&check_archive(bytes, EXPANDED_MAX)?),
        "odf" => odf(&check_archive(bytes, EXPANDED_MAX)?),
        "xls" | "xlsx" | "xlsm" | "xlsb" | "ods" => Some(sheets(bytes)?),
        _ => None,
    }
    .ok_or(Read::Unreadable)?;
    if text.len() > OUTPUT_MAX {
        return Err(Read::Limit);
    }
    Ok(text)
}

/// Count actual bytes including styles and shared strings. Keep ignored media out of
/// the parser's archive too: a workbook relationship can point to an arbitrary part.
fn check_archive(bytes: &[u8], mut remaining: u64) -> Result<Cow<'_, [u8]>, Read> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| Read::Unreadable)?;
    if zip.len() > 4096 {
        return Err(Read::Limit);
    }
    let mut kept = Vec::new();
    for i in 0..zip.len() {
        let name = zip.name_for_index(i).and_then(Result::ok).ok_or(Read::Unreadable)?;
        if name.split('/').any(|dir| matches!(dir, "media" | "Pictures" | "embeddings")) {
            continue;
        }
        let part = zip.by_index(i).map_err(|_| Read::Unreadable)?;
        if part.size() > remaining {
            return Err(Read::Limit);
        }
        let count = std::io::copy(&mut part.take(remaining + 1), &mut std::io::sink()).map_err(|_| Read::Unreadable)?;
        remaining = remaining.checked_sub(count).ok_or(Read::Limit)?;
        kept.push(i);
    }
    if kept.len() == zip.len() {
        return Ok(Cow::Borrowed(bytes));
    }
    let mut filtered = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut compressed = INPUT_MAX;
    for i in kept {
        let part = zip.by_index_raw(i).map_err(|_| Read::Unreadable)?;
        compressed = compressed.checked_sub(part.compressed_size()).ok_or(Read::Limit)?;
        filtered.raw_copy_file(part).map_err(|_| Read::Unreadable)?;
    }
    Ok(Cow::Owned(filtered.finish().map_err(|_| Read::Unreadable)?.into_inner()))
}

/// One part of a zip (an office file), as text.
fn part(zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str) -> Option<String> {
    let entry = zip.by_name(name).ok()?;
    let mut xml = String::new();
    entry.take(EXPANDED_MAX).read_to_string(&mut xml).ok()?;
    Some(xml)
}

fn docx(bytes: &[u8]) -> Option<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    Some(xml_words(&part(&mut zip, "word/document.xml")?, Some("t")))
}

fn pptx(bytes: &[u8]) -> Option<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    // ppt/slides/slide<N>.xml, in their order
    let mut slides: Vec<(u32, String)> = zip
        .file_names()
        .filter_map(|n| {
            let n = n.ok()?;
            let number = n.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?.parse().ok()?;
            Some((number, n.to_string()))
        })
        .collect();
    slides.sort();
    let mut out = String::new();
    for (number, name) in slides {
        let words = xml_words(&part(&mut zip, &name)?, Some("t"));
        if !words.trim().is_empty() {
            out.push_str(&format!("--- Diapositive {number} ---\n{}\n\n", words.trim()));
        }
    }
    Some(out)
}

fn odf(bytes: &[u8]) -> Option<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    Some(xml_words(&part(&mut zip, "content.xml")?, None))
}

/// Write only the visible prefix. Never allocate a rectangle from the declared dimensions
/// or from the distance between two cells. Tabs for gaps cost cells too.
fn streamed_sheet<'a, E>(
    mut next: impl FnMut() -> Result<Option<calamine::Cell<calamine::DataRef<'a>>>, E>,
    remaining: &mut usize,
    out: &mut String,
) -> Result<(), Read> {
    use calamine::{Data, DataType};
    let mut first = None;
    let mut previous = None;
    let mut cut = false;
    while let Some(cell) = next().map_err(|_| Read::Unreadable)? {
        let (row, column) = cell.get_position();
        if cell.get_value().is_empty() {
            continue;
        }
        if row.saturating_sub(*first.get_or_insert(row)) >= ROWS_MAX as u32 {
            cut = true;
            break;
        }
        let tabs = match previous {
            Some((r, c)) if row == r => column.saturating_sub(c).max(1) as usize,
            _ => column as usize,
        };
        let new_row = previous.is_none_or(|(r, _)| r != row);
        let cost = tabs + usize::from(new_row);
        if cost > *remaining {
            *remaining = 0;
            cut = true;
            break;
        }
        *remaining -= cost;
        if new_row && previous.is_some() {
            out.push('\n');
        }
        out.extend(std::iter::repeat_n('\t', tabs));
        let value = cell.get_value();
        if let Some(text) = value.get_string() {
            if text.len() > OUTPUT_MAX.saturating_sub(out.len()) {
                return Err(Read::Limit);
            }
            out.push_str(text);
        } else {
            out.push_str(&Data::from(value.clone()).to_string());
        }
        if out.len() > OUTPUT_MAX {
            return Err(Read::Limit);
        }
        previous = Some((row, column));
    }
    out.push('\n');
    if cut {
        out.push_str(SHEET_CUT);
    }
    Ok(())
}

/// Excel and Calc: each sheet under its name, a row a line, its cells apart by tabs.
fn sheets(bytes: &[u8]) -> Result<String, Read> {
    use calamine::{open_workbook_auto_from_rs, Reader, Sheets, Xls};
    // Only the legacy compound file reader can skip ZIP checks, regardless of the filename.
    let checked;
    let mut book = if bytes.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        Sheets::Xls(Xls::new(Cursor::new(bytes)).map_err(|_| Read::Unreadable)?)
    } else {
        checked = check_archive(bytes, EXPANDED_MAX)?;
        open_workbook_auto_from_rs(Cursor::new(checked.as_ref())).map_err(|_| Read::Unreadable)?
    };
    let mut out = String::new();
    let mut remaining = CELLS_MAX;
    for name in book.sheet_names() {
        if remaining == 0 {
            out.push_str(&format!("[« {name} » and the sheets after it are not here: too many cells before them.]\n"));
            break;
        }
        let start = out.len();
        out.push_str(&format!("--- {name} ---\n"));
        let result = match &mut book {
            Sheets::Xlsx(book) => book
                .worksheet_cells_reader(&name)
                .map_err(|_| Read::Unreadable)
                .and_then(|mut reader| streamed_sheet(|| reader.next_cell(), &mut remaining, &mut out)),
            Sheets::Xlsb(book) => book
                .worksheet_cells_reader(&name)
                .map_err(|_| Read::Unreadable)
                .and_then(|mut reader| streamed_sheet(|| reader.next_cell(), &mut remaining, &mut out)),
            // These readers load their ranges at open time, inside the limited worker.
            _ => book.worksheet_range(&name).map_err(|_| Read::Unreadable).and_then(|range| {
                for row in range.rows().take(ROWS_MAX) {
                    if remaining == 0 {
                        break;
                    }
                    for cell in row.iter().take(remaining) {
                        remaining -= 1;
                        out.push_str(&cell.to_string());
                        out.push('\t');
                        if out.len() > OUTPUT_MAX {
                            return Err(Read::Limit);
                        }
                    }
                    out.push('\n');
                }
                if remaining == 0 || range.height() > ROWS_MAX {
                    out.push_str(SHEET_CUT);
                }
                Ok(())
            }),
        };
        match result {
            Err(Read::Unreadable) => out.truncate(start), // chart, missing or malformed sheet
            Err(error) => return Err(error),
            Ok(()) => out.push('\n'),
        }
        if out.len() > OUTPUT_MAX {
            return Err(Read::Limit);
        }
    }
    Ok(out)
}

/// The words of an office XML part: a paragraph a line (`p`, `h`), tabs and breaks kept; `only_in`: the element the
/// words are in (`t` for Word and PowerPoint), else every text (OpenDocument).
pub fn xml_words(xml: &str, only_in: Option<&str>) -> String {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out = String::new();
    let mut inside = 0usize;
    let words = |inside: usize| only_in.is_none() || inside > 0;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if Some(e.local_name().as_ref()) == only_in {
                    inside += 1;
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name();
                if Some(name.as_ref()) == only_in {
                    inside = inside.saturating_sub(1);
                }
                if matches!(name.as_ref(), "p" | "h") {
                    out.push('\n');
                }
            }
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "tab" => out.push('\t'),
                "br" | "line-break" | "cr" => out.push('\n'),
                "s" => out.push(' '),
                "p" | "h" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Text(t)) if words(inside) => out.push_str(&t.xml10_content()),
            Ok(Event::CData(t)) if words(inside) => out.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(r)) if words(inside) => match r.resolve_char_ref() {
                Ok(Some(c)) => out.push(c),
                _ => out.push_str(match &*r {
                    "amp" => "&",
                    "lt" => "<",
                    "gt" => ">",
                    "quot" => "\"",
                    "apos" => "'",
                    _ => "",
                }),
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Lines trimmed at their end, no more than one blank line in a row.
pub fn squeeze(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 || out.is_empty() {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// A zip of `parts` (name, content), as an office file is.
    pub fn zipped(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let options = zip::write::SimpleFileOptions::default();
            for (name, content) in parts {
                zip.start_file(*name, options).unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    /// A PDF of one page that says `words`; none: a scan's, with nothing to read.
    pub fn pdf(words: &str) -> Vec<u8> {
        let page = if words.is_empty() { "0 0 200 200 re f".into() } else { format!("BT /F1 12 Tf 20 100 Td ({words}) Tj ET") };
        let mut out = String::from("%PDF-1.4\n");
        let mut at = Vec::new();
        for (n, object) in [
            "<</Type/Catalog/Pages 2 0 R>>".into(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Resources<</Font<</F1 5 0 R>>>>/Contents 4 0 R>>".into(),
            format!("<</Length {}>>stream\n{page}\nendstream", page.len()),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>".to_string(),
        ].into_iter().enumerate() {
            at.push(format!("{:010} 00000 n \n", out.len()));
            out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", n + 1));
        }
        let table = out.len();
        out.push_str(&format!("xref\n0 6\n0000000000 65535 f \n{}trailer<</Size 6/Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n", at.concat()));
        out.into_bytes()
    }

    pub const DOCX: &str = r#"<?xml version="1.0"?><w:document xmlns:w="w"><w:body>
        <w:p><w:r><w:t>Inscription au club de foot</w:t></w:r></w:p>
        <w:p><w:r><w:t xml:space="preserve">Nom : Zoé </w:t></w:r><w:r><w:tab/><w:t>Né le 3 &amp; 4 mai</w:t></w:r></w:p>
        <w:p><w:r><w:instrText>PAGE</w:instrText></w:r></w:p></w:body></w:document>"#;

    /// A minimal xlsx: one sheet, inline strings and a number.
    pub fn xlsx() -> Vec<u8> {
        workbook("B1")
    }

    fn workbook(last: &str) -> Vec<u8> {
        zipped(&[
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                &r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Cotisation</t></is></c><c r="B1"><v>120</v></c></row></sheetData></worksheet>"#.replace("B1", last),
            ),
        ])
    }

    #[test]
    fn sparse_sheet_stops_at_the_row_limit_without_building_a_rectangle() {
        for last in ["B2001", "XFD1048576"] {
            assert_eq!(
                document_bytes(workbook(last), "sheet.xlsx", ""),
                Read::Text(format!("--- Budget ---\nCotisation\n{SHEET_CUT}").trim_end().into())
            );
        }
        for last in ["B2000", "DV2000"] {
            let Read::Text(text) = document_bytes(workbook(last), "sheet.xlsx", "") else { panic!() };
            assert!(text.ends_with("120"));
        }
    }

    #[test]
    fn slide_bytes_share_one_expansion_budget() {
        let slides = zipped(&[("ppt/slides/slide1.xml", "first"), ("ppt/slides/slide2.xml", "second")]);
        assert!(check_archive(&slides, 11).is_ok());
        assert_eq!(check_archive(&slides, 10), Err(Read::Limit));
    }

    #[test]
    fn word_powerpoint_opendocument_and_excel_give_their_words() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let docx = write("a.docx", &zipped(&[("word/document.xml", DOCX)]));
        assert_eq!(
            document_text(&docx, "inscription.docx", "application/octet-stream"),
            Read::Text("Inscription au club de foot\nNom : Zoé \tNé le 3 & 4 mai".into())
        );
        let slide = |t: &str| format!(r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>{t}</a:t></a:r></a:p></p:sld>"#);
        let pptx = write(
            "b.pptx",
            &zipped(&[("ppt/slides/slide2.xml", &slide("Fin")), ("ppt/slides/slide1.xml", &slide("Sortie scolaire"))]),
        );
        assert_eq!(
            document_text(&pptx, "sortie.pptx", ""),
            Read::Text("--- Diapositive 1 ---\nSortie scolaire\n\n--- Diapositive 2 ---\nFin".into())
        );
        let odt = write(
            "c.odt",
            &zipped(&[(
                "content.xml",
                r#"<office:document-content xmlns:office="o" xmlns:text="t"><office:body><office:text><text:h>Menu</text:h><text:p>Soupe<text:s/>et<text:tab/>tarte</text:p></office:text></office:body></office:document-content>"#,
            )]),
        );
        assert_eq!(document_text(&odt, "menu.odt", ""), Read::Text("Menu\nSoupe et\ttarte".into()));
        let xlsx = write("d.xlsx", &xlsx());
        assert_eq!(document_text(&xlsx, "budget.xlsx", ""), Read::Text("--- Budget ---\nCotisation\t120".into()));
        // not an office file after all, a kind it doesn't know, an empty text
        let broken = write("e.docx", b"PK\x03\x04 broken");
        assert_eq!(document_text(&broken, "e.docx", ""), Read::Unreadable);
        let zip = write("f.zip", b"PK");
        assert_eq!(document_text(&zip, "photos.zip", "application/zip"), Read::Unreadable);
        let txt = write("g.txt", b"Inscription\n\n\n\nSamedi 10 h   \n");
        assert_eq!(document_text(&txt, "g.txt", "text/plain"), Read::Text("Inscription\n\nSamedi 10 h".into()));
        let empty = write("h.pdf", b"%PDF-1.4 nothing");
        assert!(matches!(document_text(&empty, "h.pdf", "application/pdf"), Read::Unreadable | Read::NoText));
    }
}
