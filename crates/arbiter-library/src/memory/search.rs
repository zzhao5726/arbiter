use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use serde::Serialize;
use uuid::Uuid;

use super::{MemoryAudience, MemoryKind, MemoryRecord, MemoryScope, MemoryStore};

#[derive(Clone, Debug)]
pub struct MemorySearch {
    pub query: String,
    pub scope: Option<MemoryScope>,
    pub kind: Option<MemoryKind>,
    pub tags: Vec<String>,
    pub limit: usize,
}

impl Default for MemorySearch {
    fn default() -> Self {
        Self {
            query: String::new(),
            scope: None,
            kind: None,
            tags: Vec::new(),
            limit: 10,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    Bm25,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemorySearchItem {
    pub id: Uuid,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub tags: Vec<String>,
    pub title: String,
    pub snippet: String,
    pub score: f64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemorySearchResult {
    pub items: Vec<MemorySearchItem>,
    pub mode: SearchMode,
}

fn terms(text: &str) -> Vec<String> {
    let mut output = Vec::new();
    let mut word = String::new();
    let mut previous_han = None;
    for character in text.chars().flat_map(char::to_lowercase) {
        let han = matches!(character, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2ffff}');
        if han || !character.is_alphanumeric() {
            if !word.is_empty() {
                output.push(std::mem::take(&mut word));
            }
        } else {
            word.push(character);
        }
        if han {
            output.push(character.to_string());
            if let Some(previous) = previous_han {
                output.push([previous, character].into_iter().collect());
            }
        }
        previous_han = han.then_some(character);
    }
    if !word.is_empty() {
        output.push(word);
    }
    output
}

fn bm25(query: &[String], documents: &[MemoryRecord]) -> Vec<(usize, f64)> {
    if query.is_empty() {
        return documents
            .iter()
            .enumerate()
            .map(|(index, _)| (index, 0.0))
            .collect();
    }
    const WEIGHTS: [f64; 3] = [3.0, 2.0, 1.0];
    let unique: BTreeSet<_> = query.iter().map(String::as_str).collect();
    let mut document_frequency = BTreeMap::new();
    let mut length_sums = [0_usize; 3];
    let corpus: Vec<_> = documents
        .iter()
        .map(|record| {
            let mut matched = BTreeSet::new();
            let fields = [
                terms(&record.metadata.title),
                terms(&record.metadata.tags.join(" ")),
                terms(&record.content),
            ];
            let mut index = 0;
            let result = fields.map(|words| {
                let length = words.len();
                length_sums[index] += length;
                index += 1;
                let mut frequencies = BTreeMap::new();
                for term in words {
                    if let Some(&term) = unique.get(term.as_str()) {
                        *frequencies.entry(term).or_insert(0_usize) += 1;
                        matched.insert(term);
                    }
                }
                (length, frequencies)
            });
            for term in matched {
                *document_frequency.entry(term).or_insert(0_usize) += 1;
            }
            result
        })
        .collect();
    let averages =
        length_sums.map(|length| (length as f64 / documents.len().max(1) as f64).max(1.0));
    let mut matches = Vec::new();
    for (index, fields) in corpus.into_iter().enumerate() {
        let mut frequencies = BTreeMap::new();
        for (field, (length, counts)) in fields.into_iter().enumerate() {
            let normalization = 0.25 + 0.75 * length as f64 / averages[field];
            for (term, count) in counts {
                *frequencies.entry(term).or_insert(0.0) +=
                    WEIGHTS[field] * count as f64 / normalization;
            }
        }
        let score: f64 = frequencies
            .into_iter()
            .map(|(term, count)| {
                let df = document_frequency[term] as f64;
                let idf = (1.0 + (documents.len() as f64 - df + 0.5) / (df + 0.5)).ln();
                idf * count * 2.2 / (count + 1.2)
            })
            .sum();
        if score > 0.0 {
            matches.push((index, score));
        }
    }
    matches.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    matches
}

impl MemoryStore {
    pub fn search(
        &self,
        audience: MemoryAudience<'_>,
        request: &MemorySearch,
    ) -> io::Result<MemorySearchResult> {
        let mut documents = self.list(audience, request.scope)?;
        documents.retain(|record| {
            request.kind.is_none_or(|kind| record.metadata.kind == kind)
                && request
                    .tags
                    .iter()
                    .all(|tag| record.metadata.tags.contains(tag))
        });
        let terms = terms(&request.query);
        let literal = request.query.trim();
        if terms.is_empty() && !literal.is_empty() {
            documents.retain(|record| {
                record.content.contains(literal) || record.metadata.title.contains(literal)
            });
        }
        let items = bm25(&terms, &documents)
            .into_iter()
            .take(request.limit)
            .map(|(index, score)| {
                let record = &documents[index];
                let content = record
                    .content
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut characters = content.chars();
                let mut snippet: String = characters.by_ref().take(240).collect();
                if characters.next().is_some() {
                    snippet.push('…');
                }
                MemorySearchItem {
                    id: record.metadata.id,
                    scope: record.metadata.scope,
                    kind: record.metadata.kind,
                    tags: record.metadata.tags.clone(),
                    title: record.metadata.title.clone(),
                    snippet,
                    score,
                    updated_at: record.metadata.updated_at,
                }
            })
            .collect();
        Ok(MemorySearchResult {
            items,
            mode: SearchMode::Bm25,
        })
    }
}
