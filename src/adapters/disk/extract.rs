//! Takes the text out of documents that aren't plain text. What comes out is split
//! into chunks, which are found again by their position in it, so the same file
//! must always give the same text.

use std::{
    io::{Cursor, Read},
    panic::{self, AssertUnwindSafe},
};

use calamine::{Reader, Xlsx, open_workbook_from_rs};
use quick_xml::{
    escape::resolve_predefined_entity,
    events::{BytesRef, Event},
};
use zip::ZipArchive;

use crate::domain::Format;

/// Where a Word document keeps its main text.
const DOCX_BODY: &str = "word/document.xml";

/// How much an XLSX or DOCX file may unpack to. A small archive can unpack to
/// gigabytes, which would all be held in memory.
const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
const TOO_BIG: &str = "it unpacks to more than can be read";

/// The text of a file of `format`, or why it can't be read, as a message for the
/// user. Text files are returned as they are, with characters that aren't valid
/// replaced.
pub fn extract(format: Format, bytes: &[u8]) -> Result<String, String> {
    match format {
        Format::Text => Ok(String::from_utf8_lossy(bytes).into_owned()),
        Format::Pdf => pdf(bytes),
        Format::Xlsx => xlsx(bytes),
        Format::Docx => docx(bytes),
    }
}

fn pdf(bytes: &[u8]) -> Result<String, String> {
    // The library panics on some files it doesn't understand. That must only skip
    // the document, not take the worker down. This needs `panic = "unwind"`, the
    // default.
    let extracted = panic::catch_unwind(AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes)
    }));
    match extracted {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(error)) => Err(format!("Couldn't read the PDF: {error}")),
        Err(_) => Err("Couldn't read the PDF: its contents aren't supported".into()),
    }
}

/// Each sheet starts with its name on a line, followed by a line for each row,
/// with its cells separated by tabs. Sheets that can't be read are left out,
/// unless none can.
fn xlsx(bytes: &[u8]) -> Result<String, String> {
    let couldnt_read = |error: String| format!("Couldn't read the workbook: {error}");
    let archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| couldnt_read(e.to_string()))?;
    check_unpacked_size(&archive, MAX_UNPACKED_BYTES).map_err(couldnt_read)?;
    let mut workbook: Xlsx<_> = open_workbook_from_rs(Cursor::new(bytes))
        .map_err(|error: calamine::XlsxError| couldnt_read(error.to_string()))?;
    let mut text = String::new();
    let mut failure = None;
    let mut any_read = false;
    for name in workbook.sheet_names() {
        let range = match workbook.worksheet_range(&name) {
            Ok(range) => range,
            Err(error) => {
                failure = Some(couldnt_read(format!("{name}: {error}")));
                continue;
            }
        };
        any_read = true;
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&name);
        text.push('\n');
        for row in range.rows() {
            let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
            text.push_str(cells.join("\t").trim_end());
            text.push('\n');
        }
    }
    match failure {
        Some(error) if !any_read => Err(error),
        _ => Ok(text),
    }
}

/// Refuses archives whose files would unpack to more than `limit`, going by the
/// sizes they give.
fn check_unpacked_size(archive: &ZipArchive<Cursor<&[u8]>>, limit: u64) -> Result<(), String> {
    let total = archive.decompressed_size().unwrap_or(u128::MAX);
    if total > u128::from(limit) {
        return Err(TOO_BIG.into());
    }
    Ok(())
}

/// Reads all of `file`, unless it's longer than `limit`. The sizes in an archive
/// may be wrong, so this doesn't go by them alone.
fn read_at_most(file: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(TOO_BIG.into());
    }
    Ok(bytes)
}

/// Each paragraph is on a line of its own. Tables have a paragraph in each cell,
/// so their cells are too.
fn docx(bytes: &[u8]) -> Result<String, String> {
    let couldnt_read = |error: String| format!("Couldn't read the Word document: {error}");
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|error| couldnt_read(error.to_string()))?;
    check_unpacked_size(&archive, MAX_UNPACKED_BYTES).map_err(couldnt_read)?;
    let file = archive
        .by_name(DOCX_BODY)
        .map_err(|error| couldnt_read(error.to_string()))?;
    let body = read_at_most(file, MAX_UNPACKED_BYTES).map_err(couldnt_read)?;
    docx_body(&body).map_err(couldnt_read)
}

/// The text in `word/document.xml`: that of `w:t` elements, with tabs and breaks.
/// Only those in runs count: paragraph settings have `w:tab` elements too, for
/// where tabs stop.
fn docx_body(xml: &[u8]) -> Result<String, String> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buffer = Vec::new();
    let mut text = String::new();
    let mut in_text = false;
    let mut in_run = false;
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| error.to_string())?;
        match event {
            Event::Start(element) => match element.local_name().as_ref() {
                "t" => in_text = true,
                "r" => in_run = true,
                _ => {}
            },
            Event::End(element) => match element.local_name().as_ref() {
                "t" => in_text = false,
                "r" => in_run = false,
                "p" => text.push('\n'),
                _ => {}
            },
            Event::Empty(element) => match element.local_name().as_ref() {
                "tab" if in_run => text.push('\t'),
                "br" | "cr" if in_run => text.push('\n'),
                "p" => text.push('\n'),
                _ => {}
            },
            Event::Text(content) if in_text => text.push_str(&content.xml10_content()),
            Event::CData(content) if in_text => {
                text.push_str(&content);
            }
            Event::GeneralRef(reference) if in_text => push_reference(&mut text, &reference)?,
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(text)
}

/// Adds the character that `&...;` stands for.
fn push_reference(text: &mut String, reference: &BytesRef) -> Result<(), String> {
    if let Some(character) = reference
        .resolve_char_ref()
        .map_err(|error| error.to_string())?
    {
        text.push(character);
        return Ok(());
    }
    let name = reference.xml10_content();
    let resolved =
        resolve_predefined_entity(&name).ok_or_else(|| format!("Unknown entity &{name};"))?;
    text.push_str(resolved);
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;

    /// A zip archive with `files`, which are paths and contents.
    pub fn zip_with(files: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in files {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(contents.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// A Word document whose body has these paragraphs, in the XML of `w:p`.
    pub fn docx_with(paragraphs: &str) -> Vec<u8> {
        let body = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{paragraphs}</w:body></w:document>"#
        );
        zip_with(&[(DOCX_BODY, &body)])
    }

    /// A workbook with one sheet called `Sheet1`, with `rows` of inline strings.
    pub fn xlsx_with(rows: &[&[&str]]) -> Vec<u8> {
        let columns = ["A", "B", "C", "D"];
        let rows: String = rows
            .iter()
            .enumerate()
            .map(|(index, cells)| {
                let number = index + 1;
                let cells: String = cells
                    .iter()
                    .zip(columns)
                    .map(|(cell, column)| {
                        format!(
                            r#"<c r="{column}{number}" t="inlineStr"><is><t>{cell}</t></is></c>"#
                        )
                    })
                    .collect();
                format!(r#"<row r="{number}">{cells}</row>"#)
            })
            .collect();
        let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let relationships = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let package = "http://schemas.openxmlformats.org/package/2006/relationships";
        zip_with(&[
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="{package}"><Relationship Id="rId1" Type="{relationships}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/workbook.xml",
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="{main}" xmlns:r="{relationships}"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="{package}"><Relationship Id="rId1" Type="{relationships}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/worksheets/sheet1.xml",
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="{main}"><sheetData>{rows}</sheetData></worksheet>"#
                ),
            ),
        ])
    }

    #[test]
    fn word_documents_have_a_line_for_each_paragraph() {
        let document = docx_with(
            "<w:p><w:r><w:t>Tom &amp; Jerry</w:t></w:r><w:r><w:tab/><w:t xml:space=\"preserve\"> run</w:t></w:r></w:p>\
             <w:p><w:r><w:t>caf&#233;</w:t><w:br/><w:t>next</w:t></w:r></w:p><w:p/>",
        );
        let text = extract(Format::Docx, &document).unwrap();
        assert_eq!(text, "Tom & Jerry\t run\ncafé\nnext\n\n");
    }

    #[test]
    fn tab_stops_of_paragraphs_are_not_tabs() {
        let document = docx_with(
            "<w:p><w:pPr><w:tabs><w:tab w:val=\"left\" w:pos=\"720\"/></w:tabs></w:pPr>\
             <w:r><w:t>a</w:t><w:tab/><w:t>b</w:t></w:r></w:p>",
        );
        assert_eq!(extract(Format::Docx, &document).unwrap(), "a\tb\n");
    }

    #[test]
    fn archives_that_unpack_to_too_much_are_refused() {
        let contents = "x".repeat(100);
        let bytes = zip_with(&[("a.xml", &contents)]);
        let archive = ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
        assert_eq!(check_unpacked_size(&archive, 99), Err(TOO_BIG.into()));
        assert_eq!(check_unpacked_size(&archive, 100), Ok(()));
        let read = |limit| read_at_most(contents.as_bytes(), limit);
        assert_eq!(read(99), Err(TOO_BIG.into()));
        assert_eq!(read(100).unwrap().len(), 100);
    }

    #[test]
    fn workbooks_have_a_line_for_each_row_under_the_sheet_name() {
        let workbook = xlsx_with(&[&["Name", "Total"], &["Ana", "12"]]);
        let text = extract(Format::Xlsx, &workbook).unwrap();
        assert_eq!(text, "Sheet1\nName\tTotal\nAna\t12\n");
    }

    #[test]
    fn files_that_are_not_what_their_names_say_are_refused() {
        for format in [Format::Pdf, Format::Xlsx, Format::Docx] {
            let extracted = extract(format, b"plain text");
            assert!(extracted.is_err(), "{format:?}: {extracted:?}");
        }
        let without_body = zip_with(&[("other.xml", "<a/>")]);
        assert!(extract(Format::Docx, &without_body).is_err());
    }

    #[test]
    fn extracting_gives_the_same_text_each_time() {
        let document = docx_with("<w:p><w:r><w:t>same</w:t></w:r></w:p>");
        assert_eq!(
            extract(Format::Docx, &document),
            extract(Format::Docx, &document)
        );
    }
}
