use std::{
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use super::chunks::MAX_CHUNK_LENGTH;

/// How many documents a search can return.
pub const RESULT_LIMITS: RangeInclusive<usize> = 1..=50;
/// How many documents a search returns unless the user chose otherwise.
pub const DEFAULT_RESULT_LIMIT: usize = 10;

/// Embedding models cut off longer text, just as with chunks.
const MAX_QUERY_LENGTH: usize = MAX_CHUNK_LENGTH;
/// How much less similar than the most similar chunk of all documents a chunk
/// can be to still count as a match. It's relative to that one, as models differ
/// in how similar they find unrelated texts.
const MATCH_MARGIN: f32 = 0.05;
/// How much of what a score lacks to be perfect further matches can make up for.
/// It's limited so that long documents don't win just by having many chunks.
const MAX_BONUS: f32 = 0.2;
/// How much of the bonus is still missing after each further match.
const BONUS_DECAY: f32 = 0.5;

/// A document found by a search.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentMatch {
    /// The path of its item.
    pub directory: String,
    /// Its path, relative to the directory.
    pub name: String,
    /// From 0 to 1. The most similar chunk decides most of it, and further
    /// matches add a little.
    pub score: f32,
    /// How many of its chunks are about as similar as the best one of all
    /// documents.
    pub matching_chunks: usize,
    pub chunk_count: usize,
}

impl DocumentMatch {
    pub fn path(&self) -> PathBuf {
        Path::new(&self.directory).join(&self.name)
    }
}

/// Compares chunks with a query, to find the documents that fit best.
pub struct Ranking {
    query: Vec<f32>,
    documents: Vec<Candidate>,
}

struct Candidate {
    directory: String,
    name: String,
    /// How similar each of its chunks is to the query.
    similarities: Vec<f32>,
}

impl Ranking {
    /// `query` is the embedding of what to look for.
    pub fn new(query: Vec<f32>) -> Self {
        Self {
            query,
            documents: Vec::new(),
        }
    }

    /// Adds a chunk of the document called `name` in `directory`. All chunks of a
    /// document have to be added one after another. Embeddings that can't be
    /// compared with the query are left out.
    pub fn add_chunk(&mut self, directory: &str, name: &str, embedding: &[f32]) {
        let Some(similarity) = similarity(&self.query, embedding) else {
            return;
        };
        match self.documents.last_mut() {
            Some(last) if last.name == name && last.directory == directory => {
                last.similarities.push(similarity);
            }
            _ => self.documents.push(Candidate {
                directory: directory.to_owned(),
                name: name.to_owned(),
                similarities: vec![similarity],
            }),
        }
    }

    /// The best documents, up to `limit`, starting with the best one. Those that
    /// have nothing in common with the query are left out.
    pub fn select(self, limit: usize) -> Vec<DocumentMatch> {
        let documents = self.documents.iter();
        let similarities = documents.flat_map(|document| &document.similarities);
        let best = similarities.copied().fold(f32::NEG_INFINITY, f32::max);
        let documents = self.documents.into_iter();
        let mut matches: Vec<_> = documents
            .map(|document| document.compare(best - MATCH_MARGIN))
            .filter(|found| found.score > 0.0)
            .collect();
        matches.sort_by(|a, b| {
            let by_score = b.score.total_cmp(&a.score);
            by_score
                .then_with(|| a.directory.cmp(&b.directory))
                .then_with(|| a.name.cmp(&b.name))
        });
        matches.truncate(limit);
        matches
    }
}

impl Candidate {
    /// Chunks count as matches if they're at least as similar as `threshold`, and
    /// have anything in common with the query.
    fn compare(self, threshold: f32) -> DocumentMatch {
        let similarities = self.similarities.iter().copied();
        let best = similarities.clone().fold(0.0, f32::max).min(1.0);
        let matching =
            similarities.filter(|similarity| *similarity >= threshold && *similarity > 0.0);
        let matching_chunks = matching.count();
        let further = matching_chunks.saturating_sub(1);
        let missing_bonus = BONUS_DECAY.powf(further as f32);
        DocumentMatch {
            directory: self.directory,
            name: self.name,
            score: best + (1.0 - best) * MAX_BONUS * (1.0 - missing_bonus),
            matching_chunks,
            chunk_count: self.similarities.len(),
        }
    }
}

/// The cosine similarity of two embeddings, from -1 to 1. There is none if they
/// differ in length or one has no direction.
fn similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() {
        return None;
    }
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    let similarity = dot(a, b) / (dot(a, a).sqrt() * dot(b, b).sqrt());
    similarity.is_finite().then_some(similarity)
}

/// Returns the query without whitespace around it, or a message for the user if
/// it can't be searched for.
pub fn check_query(query: &str) -> Result<&str, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Enter what you're looking for".into());
    }
    let length = query.chars().count();
    if length > MAX_QUERY_LENGTH {
        return Err(format!(
            "Your request has {length} characters, but can only have {MAX_QUERY_LENGTH}"
        ));
    }
    Ok(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two numbers that are this similar to `[1.0, 0.0]`.
    fn embedding(similarity: f32) -> [f32; 2] {
        [similarity, (1.0 - similarity * similarity).sqrt()]
    }

    fn select(documents: &[(&str, &[f32])], limit: usize) -> Vec<DocumentMatch> {
        let mut ranking = Ranking::new(vec![1.0, 0.0]);
        for (name, similarities) in documents {
            for similarity in *similarities {
                ranking.add_chunk("/a", name, &embedding(*similarity));
            }
        }
        ranking.select(limit)
    }

    fn names(matches: &[DocumentMatch]) -> Vec<&str> {
        matches.iter().map(|found| found.name.as_str()).collect()
    }

    #[test]
    fn the_best_documents_come_first_up_to_the_limit() {
        let documents: [(&str, &[f32]); 4] = [
            ("c", &[0.5]),
            ("a", &[0.1, 0.9]),
            ("b", &[0.7]),
            ("d", &[-0.5]),
        ];
        assert_eq!(names(&select(&documents, 10)), ["a", "b", "c"]);
        assert_eq!(names(&select(&documents, 2)), ["a", "b"]);
        assert!(select(&[], 10).is_empty());
    }

    #[test]
    fn further_matches_raise_the_score_a_little() {
        let many = [0.7; 500];
        let documents: [(&str, &[f32]); 3] =
            [("one", &[0.7]), ("two", &[0.7, 0.68, 0.2]), ("many", &many)];
        let found = select(&documents, 10);
        assert_eq!(names(&found), ["many", "two", "one"]);
        let counts = found.iter();
        let counts = counts.map(|found| (found.matching_chunks, found.chunk_count));
        assert_eq!(counts.collect::<Vec<_>>(), [(500, 500), (2, 3), (1, 1)]);
        // A long document doesn't win over one with a clearly better chunk.
        let found = select(&[("many", &many), ("better", &[0.8])], 10);
        assert_eq!(names(&found), ["better", "many"]);
        assert_eq!(found[1].matching_chunks, 0);
        assert!(found.iter().all(|found| found.score <= 1.0));
    }

    #[test]
    fn documents_with_nothing_in_common_with_the_query_are_left_out() {
        assert!(select(&[("a", &[0.0, 0.0]), ("b", &[-0.01, -0.01])], 10).is_empty());
        // Even if the best chunk is hardly similar either.
        let found = select(&[("unrelated", &[0.0, 0.0]), ("related", &[0.04, 0.0])], 10);
        assert_eq!(names(&found), ["related"]);
        assert_eq!(found[0].matching_chunks, 1);
    }

    #[test]
    fn documents_with_the_same_name_are_told_apart_by_directory() {
        let mut ranking = Ranking::new(vec![1.0]);
        for directory in ["/a", "/b"] {
            ranking.add_chunk(directory, "1", &[1.0]);
        }
        let found = ranking.select(10);
        let paths: Vec<_> = found.iter().map(DocumentMatch::path).collect();
        assert_eq!(paths, ["/a/1", "/b/1"].map(PathBuf::from));
        assert!(found.iter().all(|found| found.chunk_count == 1));
    }

    #[test]
    fn equal_documents_are_ordered_by_path() {
        let mut ranking = Ranking::new(vec![1.0]);
        for (directory, name) in [("/b", "1"), ("/a", "2"), ("/a", "1")] {
            // How long an embedding is doesn't matter.
            ranking.add_chunk(directory, name, &[3.0]);
        }
        let found = ranking.select(10);
        let paths: Vec<_> = found.iter().map(DocumentMatch::path).collect();
        assert_eq!(paths, ["/a/1", "/a/2", "/b/1"].map(PathBuf::from));
        assert!(found.iter().all(|found| found.score == 1.0));
    }

    #[test]
    fn embeddings_that_cannot_be_compared_are_left_out() {
        let mut ranking = Ranking::new(vec![1.0, 0.0]);
        for embedding in [&[][..], &[1.0], &[0.0, 0.0], &[f32::NAN, 1.0]] {
            ranking.add_chunk("/a", "a", embedding);
        }
        // They don't count as chunks of a document with others either.
        ranking.add_chunk("/a", "a", &[1.0, 0.0]);
        let found = ranking.select(10);
        assert_eq!(names(&found), ["a"]);
        assert_eq!(found[0].chunk_count, 1);
    }

    #[test]
    fn queries_need_text_that_is_not_too_long() {
        assert_eq!(check_query(" a\nb \n"), Ok("a\nb"));
        assert!(check_query(" \n").is_err());
        // Characters are counted, not bytes.
        let longest = "\u{e9}".repeat(MAX_QUERY_LENGTH);
        assert!(check_query(&longest).is_ok());
        assert!(check_query(&(longest + "a")).is_err());
    }
}
