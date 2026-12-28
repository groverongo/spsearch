use std::ops::{Range, RangeInclusive};

/// How many embedding calls can run at the same time.
pub const PARALLEL_EMBEDS: RangeInclusive<usize> = 1..=50;
/// How many embedding calls run at the same time unless the user chose otherwise.
pub const DEFAULT_PARALLEL_EMBEDS: usize = 4;

/// How long a chunk can be, in characters. Embedding models only read so much:
/// even if every byte were a token of its own, this many characters would take
/// up to 8,000 tokens.
pub(super) const MAX_CHUNK_LENGTH: usize = 2000;
/// Chunks end at a paragraph, line or word, unless that would make them shorter
/// than this.
const MIN_CHUNK_LENGTH: usize = MAX_CHUNK_LENGTH / 2;
/// How much of the end of a chunk the next one repeats at most, so that what's
/// said across the border can be found too.
const OVERLAP: usize = MAX_CHUNK_LENGTH / 10;

/// A part of a document's text, with what it means.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    /// Where it is in the document's text, in bytes. That's only certain while
    /// the document still has the same hash.
    pub range: Range<usize>,
    /// Can only be compared with embeddings made with the same approach.
    pub embedding: Vec<f32>,
}

/// Splits the text of a document into chunks, and returns where they are, in
/// order. Blank text has none.
pub fn split(text: &str) -> Vec<Range<usize>> {
    let mut chunks = Vec::new();
    let Range { mut start, end } = trim(text, 0..text.len());
    while let Some(limit) = byte_index(&text[start..end], MAX_CHUNK_LENGTH) {
        let chunk = start..start + find_end(&text[start..start + limit]);
        start += find_overlap(&text[chunk.clone()]);
        chunks.push(trim(text, chunk));
    }
    chunks.push(trim(text, start..end));
    chunks.retain(|chunk| !chunk.is_empty());
    chunks
}

/// Leaves out whitespace at the start and end of a part of `text`.
fn trim(text: &str, range: Range<usize>) -> Range<usize> {
    let part = text[range.clone()].trim_start();
    let start = range.end - part.len();
    start..start + part.trim_end().len()
}

/// Where the character at `index` starts, if `text` is longer than that.
fn byte_index(text: &str, index: usize) -> Option<usize> {
    text.char_indices().nth(index).map(|(start, _)| start)
}

/// Where to end a chunk that starts with `text`, which is as long as it can be.
fn find_end(text: &str) -> usize {
    let start = byte_index(text, MIN_CHUNK_LENGTH).unwrap_or_default();
    let optional = &text[start..];
    let end = optional
        .rfind("\n\n")
        .or_else(|| optional.rfind('\n'))
        .or_else(|| optional.rfind(char::is_whitespace));
    end.map_or(text.len(), |end| start + end)
}

/// Where the part of `chunk` to repeat starts. That's at a word, if there is one.
fn find_overlap(chunk: &str) -> usize {
    let start = chunk
        .char_indices()
        .nth_back(OVERLAP - 1)
        .map_or(0, |(start, _)| start);
    let word = chunk[start..].find(char::is_whitespace);
    start + word.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(text: &str) -> usize {
        text.chars().count()
    }

    fn split_text(text: &str) -> Vec<&str> {
        split(text).into_iter().map(|chunk| &text[chunk]).collect()
    }

    /// Different words, so that each part of the text is unique.
    fn words(count: usize) -> String {
        let words: Vec<_> = (0..count).map(|index| format!("word{index:04}")).collect();
        words.join(" ")
    }

    #[test]
    fn short_text_is_one_chunk_and_blank_text_none() {
        assert!(split_text("").is_empty());
        assert!(split_text(" \n\n\t ").is_empty());
        assert!(split_text(&" ".repeat(MAX_CHUNK_LENGTH * 2)).is_empty());
        assert_eq!(split_text("\n One.\n\nTwo. \n"), ["One.\n\nTwo."]);
        let longest = "a".repeat(MAX_CHUNK_LENGTH);
        assert_eq!(split_text(&longest), [longest.as_str()]);
    }

    #[test]
    fn long_text_is_split_between_words_with_some_overlap() {
        let text = words(1000);
        let chunks = split_text(&text);
        assert!(chunks.len() > 2);
        // Without what's repeated, the chunks make up the whole text again.
        let mut joined = chunks[0].to_owned();
        for chunk in &chunks[1..] {
            let first_word = chunk.split(' ').next().unwrap();
            let start = joined.find(first_word).unwrap();
            let repeated = &joined[start..];
            assert!(chunk.starts_with(repeated));
            assert!((1..=OVERLAP).contains(&length(repeated)));
            joined.replace_range(start.., chunk);
        }
        assert_eq!(joined, text);
        assert!(chunks.iter().all(|chunk| length(chunk) <= MAX_CHUNK_LENGTH));
    }

    #[test]
    fn paragraphs_are_preferred_to_lines_and_lines_to_words() {
        let part = words(MIN_CHUNK_LENGTH / "word0000".len());
        assert!((MIN_CHUNK_LENGTH..MAX_CHUNK_LENGTH).contains(&part.len()));
        for text in [
            format!("{part}\n\nNew paragraph\nand line {part}"),
            format!("{part}\nNew line and words {part}"),
        ] {
            assert_eq!(split_text(&text)[0], part);
        }
        // Not if that would leave a very short chunk.
        let text = format!("Title\n\n{part} {part}");
        let chunks = split_text(&text);
        assert!(length(chunks[0]) >= MIN_CHUNK_LENGTH);
    }

    #[test]
    fn text_without_spaces_is_split_between_characters() {
        for character in ["a", "é", "語", "🦀"] {
            let text = character.repeat(MAX_CHUNK_LENGTH * 2);
            let chunks = split_text(&text);
            assert_eq!(length(chunks[0]), MAX_CHUNK_LENGTH);
            let total: usize = chunks.iter().map(|chunk| length(chunk)).sum();
            let repeated = OVERLAP * (chunks.len() - 1);
            assert_eq!(total, length(&text) + repeated);
        }
    }
}
