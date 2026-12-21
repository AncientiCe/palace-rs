//! Byte-level BPE tokenizer read from a Hugging Face `tokenizer.json`, for
//! models that do not use BERT WordPiece (Qwen3-Embedding, ModernBERT).
//!
//! It follows the `tokenizers` library for this pipeline: added tokens are
//! split off first (those marked `normalized: false` on the raw text, the
//! rest after NFC), then the GPT-2 pre-tokenizer pattern splits words, each
//! word's UTF-8 bytes map to the byte-level alphabet, and BPE merges apply in
//! rank order.

use anyhow::{Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use unicode_normalization::UnicodeNormalization;

/// GPT-2's pattern without `\s+(?!\S)`, whose lookahead the `regex` crate
/// lacks; [`pre_tokens`] gives back the last whitespace character instead.
static PRE_TOKEN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"'s|'t|'re|'ve|'m|'ll|'d| ?\p{L}+| ?\p{N}+| ?[^\s\p{L}\p{N}]+|\s+")
        .expect("valid pre-tokenizer pattern")
});

/// Qwen2's pattern (Qwen3 embedders) without `\s+(?!\S)`, handled the
/// same way as in [`PRE_TOKEN`].
static QWEN_PRE_TOKEN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+",
    )
    .expect("valid pre-tokenizer pattern")
});

/// Words cached before the cache is cleared, to bound memory.
const CACHE_LIMIT: usize = 200_000;

struct AddedToken {
    content: String,
    id: i64,
    lstrip: bool,
    rstrip: bool,
}

pub struct BpeTokenizer {
    vocab: HashMap<String, i64>,
    /// `(left, right)` → `(rank, merged id)`.
    merges: HashMap<(i64, i64), (usize, i64)>,
    byte_ids: [i64; 256],
    /// Added tokens matched on the raw text, longest first.
    raw_added: Vec<AddedToken>,
    /// Added tokens matched after normalization, longest first.
    normalized_added: Vec<AddedToken>,
    /// Special tokens put before and after the text (`[CLS]`/`[SEP]`, or
    /// what the file's `TemplateProcessing` names).
    prefix_ids: Vec<i64>,
    suffix_ids: Vec<i64>,
    pub pad_id: i64,
    /// Qwen2 pre-tokenization instead of GPT-2's.
    qwen: bool,
    cache: Mutex<HashMap<String, Vec<i64>>>,
}

enum Piece<'a> {
    Text(&'a str),
    Token(i64),
}

/// GPT-2's byte → character table: printable bytes stand for themselves,
/// the rest map to code points from 256 up.
fn byte_chars() -> [char; 256] {
    let mut chars = ['\0'; 256];
    let mut next = 256u32;
    for byte in 0..=255u8 {
        let printable = (33..=126).contains(&byte)
            || (161..=172).contains(&byte)
            || (174..=255).contains(&byte);
        chars[byte as usize] = if printable {
            char::from(byte)
        } else {
            let c = char::from_u32(next).expect("valid code point");
            next += 1;
            c
        };
    }
    chars
}

impl BpeTokenizer {
    pub fn from_file(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).context("reading tokenizer.json")?;
        Self::from_json(&text)
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let json: Value = serde_json::from_str(text).context("parsing tokenizer.json")?;
        let model = &json["model"];
        anyhow::ensure!(model["type"] == "BPE", "tokenizer.json model is not BPE");
        let vocab: HashMap<String, i64> = model["vocab"]
            .as_object()
            .context("tokenizer.json has no vocab")?
            .iter()
            .filter_map(|(token, id)| Some((token.clone(), id.as_i64()?)))
            .collect();

        let chars = byte_chars();
        // Bytes that never occur in UTF-8 (0xC0, 0xC1, 0xF5..) may be missing.
        let mut byte_ids = [0i64; 256];
        for (byte, c) in chars.iter().enumerate() {
            match vocab.get(&c.to_string()) {
                Some(&id) => byte_ids[byte] = id,
                None if std::str::from_utf8(&[byte as u8]).is_err() => {}
                None => anyhow::bail!("vocab lacks byte {byte}"),
            }
        }

        let mut merges = HashMap::new();
        for (rank, merge) in model["merges"]
            .as_array()
            .context("tokenizer.json has no merges")?
            .iter()
            .enumerate()
        {
            let (left, right) = match merge {
                Value::String(pair) => pair
                    .split_once(' ')
                    .map(|(l, r)| (l.to_string(), r.to_string()))
                    .context("merge without a space")?,
                Value::Array(pair) if pair.len() == 2 => (
                    pair[0].as_str().unwrap_or_default().to_string(),
                    pair[1].as_str().unwrap_or_default().to_string(),
                ),
                _ => anyhow::bail!("unreadable merge {merge}"),
            };
            let (Some(&l), Some(&r), Some(&merged)) = (
                vocab.get(&left),
                vocab.get(&right),
                vocab.get(&format!("{left}{right}")),
            ) else {
                continue;
            };
            merges.entry((l, r)).or_insert((rank, merged));
        }

        let mut raw_added = Vec::new();
        let mut normalized_added = Vec::new();
        for token in json["added_tokens"].as_array().into_iter().flatten() {
            let added = AddedToken {
                content: token["content"].as_str().unwrap_or_default().to_string(),
                id: token["id"].as_i64().context("added token without id")?,
                lstrip: token["lstrip"].as_bool().unwrap_or(false),
                rstrip: token["rstrip"].as_bool().unwrap_or(false),
            };
            if added.content.is_empty() {
                continue;
            }
            if token["normalized"].as_bool().unwrap_or(false) {
                normalized_added.push(added);
            } else {
                raw_added.push(added);
            }
        }
        raw_added.sort_by_key(|t| std::cmp::Reverse(t.content.len()));
        normalized_added.sort_by_key(|t| std::cmp::Reverse(t.content.len()));

        let special = |name: &str| -> Result<i64> {
            raw_added
                .iter()
                .chain(&normalized_added)
                .find(|t| t.content == name)
                .map(|t| t.id)
                .or_else(|| vocab.get(name).copied())
                .with_context(|| format!("tokenizer lacks {name}"))
        };
        let (prefix_ids, suffix_ids) = match template(&json["post_processor"]) {
            Some((before, after)) => (
                before
                    .iter()
                    .map(|t| special(t))
                    .collect::<Result<Vec<_>>>()?,
                after
                    .iter()
                    .map(|t| special(t))
                    .collect::<Result<Vec<_>>>()?,
            ),
            None => (vec![special("[CLS]")?], vec![special("[SEP]")?]),
        };
        let pad_id = special("[PAD]")
            .or_else(|_| special("<|endoftext|>"))
            .unwrap_or(0);
        let qwen = json["pre_tokenizer"].to_string().contains("\"Split\"");

        Ok(Self {
            vocab,
            merges,
            byte_ids,
            raw_added,
            normalized_added,
            prefix_ids,
            suffix_ids,
            pad_id,
            qwen,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Token ids of `text`, without `[CLS]`/`[SEP]`.
    pub fn tokenize(&self, text: &str) -> Vec<i64> {
        let mut ids = Vec::new();
        for piece in split_added(text, &self.raw_added) {
            match piece {
                Piece::Token(id) => ids.push(id),
                Piece::Text(raw) => {
                    let normalized: String = raw.nfc().collect();
                    for inner in split_added(&normalized, &self.normalized_added) {
                        match inner {
                            Piece::Token(id) => ids.push(id),
                            Piece::Text(segment) => {
                                let pattern = if self.qwen {
                                    &QWEN_PRE_TOKEN
                                } else {
                                    &PRE_TOKEN
                                };
                                for word in pre_tokens(segment, pattern) {
                                    self.word_ids(word, &mut ids);
                                }
                            }
                        }
                    }
                }
            }
        }
        ids
    }

    /// Prefix specials, tokens, suffix specials, cut to `max_len` ids.
    pub fn encode_ids(&self, text: &str, max_len: usize) -> Vec<i64> {
        let specials = self.prefix_ids.len() + self.suffix_ids.len();
        let mut pieces = self.tokenize(text);
        pieces.truncate(max_len.saturating_sub(specials));
        let mut ids = Vec::with_capacity(pieces.len() + specials);
        ids.extend_from_slice(&self.prefix_ids);
        ids.extend_from_slice(&pieces);
        ids.extend_from_slice(&self.suffix_ids);
        ids
    }

    fn word_ids(&self, word: &str, out: &mut Vec<i64>) {
        if let Ok(cache) = self.cache.lock() {
            if let Some(ids) = cache.get(word) {
                out.extend_from_slice(ids);
                return;
            }
        }
        let ids = self.bpe(word);
        out.extend_from_slice(&ids);
        if let Ok(mut cache) = self.cache.lock() {
            if cache.len() >= CACHE_LIMIT {
                cache.clear();
            }
            cache.insert(word.to_string(), ids);
        }
    }

    fn bpe(&self, word: &str) -> Vec<i64> {
        let mut symbols: Vec<i64> = word.bytes().map(|b| self.byte_ids[b as usize]).collect();
        loop {
            let best = symbols
                .windows(2)
                .filter_map(|pair| {
                    self.merges
                        .get(&(pair[0], pair[1]))
                        .map(|&(rank, merged)| (rank, pair[0], pair[1], merged))
                })
                .min_by_key(|&(rank, ..)| rank);
            let Some((_, left, right, merged)) = best else {
                return symbols;
            };
            let mut next = Vec::with_capacity(symbols.len());
            let mut i = 0;
            while i < symbols.len() {
                if i + 1 < symbols.len() && symbols[i] == left && symbols[i + 1] == right {
                    next.push(merged);
                    i += 2;
                } else {
                    next.push(symbols[i]);
                    i += 1;
                }
            }
            symbols = next;
        }
    }

    /// Size of the vocabulary, added tokens aside.
    pub fn vocab_len(&self) -> usize {
        self.vocab.len()
    }
}

/// Split `text` on `tokens` (sorted longest first), leftmost match first,
/// longest at that position; `lstrip`/`rstrip` tokens take the whitespace
/// beside them.
fn split_added<'a>(text: &'a str, tokens: &[AddedToken]) -> Vec<Piece<'a>> {
    if tokens.is_empty() {
        return vec![Piece::Text(text)];
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    while pos < text.len() {
        let rest = &text[pos..];
        let found = tokens.iter().find(|t| rest.starts_with(t.content.as_str()));
        let Some(token) = found else {
            pos += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let mut match_start = pos;
        let mut match_end = pos + token.content.len();
        if token.lstrip {
            match_start = start + text[start..pos].trim_end().len();
        }
        if token.rstrip {
            match_end = text.len() - text[match_end..].trim_start().len();
        }
        if match_start > start {
            pieces.push(Piece::Text(&text[start..match_start]));
        }
        pieces.push(Piece::Token(token.id));
        start = match_end;
        pos = match_end;
    }
    if start < text.len() {
        pieces.push(Piece::Text(&text[start..]));
    }
    pieces
}

/// The special tokens before and after `$A` in a `TemplateProcessing`
/// post-processor (also inside a `Sequence`), by token name.
fn template(post: &Value) -> Option<(Vec<String>, Vec<String>)> {
    if post["type"] == "Sequence" {
        return post["processors"].as_array()?.iter().find_map(template);
    }
    if post["type"] != "TemplateProcessing" {
        return None;
    }
    let (mut before, mut after, mut seen) = (Vec::new(), Vec::new(), false);
    for item in post["single"].as_array()? {
        if item.get("Sequence").is_some() {
            seen = true;
        } else if let Some(name) = item["SpecialToken"]["id"].as_str() {
            if seen { &mut after } else { &mut before }.push(name.to_string());
        }
    }
    Some((before, after))
}

/// Pre-tokenization with `pattern`. A whitespace run followed by a word
/// leaves its last character to that word, as `\s+(?!\S)` does; a run
/// ending in a line break (Qwen's `\s*[\r\n]+`) is kept whole.
fn pre_tokens<'a>(text: &'a str, pattern: &Regex) -> Vec<&'a str> {
    let mut words = Vec::new();
    let mut pos = 0;
    while pos < text.len() {
        let Some(m) = pattern.find_at(text, pos) else {
            break;
        };
        let mut end = m.end();
        let word = &text[m.start()..end];
        let line_break_run =
            std::ptr::eq(pattern, &*QWEN_PRE_TOKEN) && word.ends_with(['\r', '\n']);
        if end < text.len() && !line_break_run && word.chars().all(char::is_whitespace) {
            let mut chars = word.chars();
            if let (Some(last), Some(_)) = (chars.next_back(), chars.next()) {
                end -= last.len_utf8();
            }
        }
        words.push(&text[m.start()..end]);
        pos = end;
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_tokens_leave_a_space_to_the_next_word() {
        assert_eq!(pre_tokens("a   b", &PRE_TOKEN), vec!["a", "  ", " b"]);
        assert_eq!(
            pre_tokens("it's 42!\n", &PRE_TOKEN),
            vec!["it", "'s", " 42", "!", "\n"]
        );
        assert_eq!(pre_tokens("x\n\ny", &PRE_TOKEN), vec!["x", "\n", "\n", "y"]);
    }

    #[test]
    fn qwen_pre_tokens_keep_line_breaks_together_and_split_digits() {
        assert_eq!(
            pre_tokens("a  b\n\ny", &QWEN_PRE_TOKEN),
            vec!["a", " ", " b", "\n\n", "y"]
        );
        assert_eq!(
            pre_tokens("v123", &QWEN_PRE_TOKEN),
            vec!["v", "1", "2", "3"]
        );
    }

    #[test]
    fn byte_table_covers_every_byte_once() {
        let chars = byte_chars();
        let unique: std::collections::HashSet<char> = chars.iter().copied().collect();
        assert_eq!(unique.len(), 256);
        assert_eq!(chars[b'a' as usize], 'a');
        assert_eq!(chars[b' ' as usize], 'Ġ');
    }
}
