//! Ranking of the schema registry for a query of several words.

use std::cmp::Reverse;

/// Words of a query, in lower case.
pub(super) struct QueryWords(Vec<String>);

/// How well an entry matches: words found, then the weight of where they were.
type Relevance = (usize, u32);

impl QueryWords {
    pub fn new(query: &str) -> Self {
        let mut words: Vec<String> = Vec::new();
        for word in query.to_lowercase().split_whitespace() {
            // "payments" also finds "payment", which is part of it.
            let word = match word.strip_suffix('s') {
                Some(singular) if singular.chars().count() > 2 => singular,
                _ => word,
            };
            if !words.iter().any(|known| known == word) {
                words.push(word.to_string());
            }
        }
        // "a" and "of" are in almost every entry.
        if words.iter().any(|word| word.chars().count() > 2) {
            words.retain(|word| word.chars().count() > 2);
        }
        Self(words)
    }

    /// The relevance of an entry with these texts and their weights, or `None`
    /// when fewer than half of the words are in it.
    pub fn relevance(&self, fields: &[(&str, u32)]) -> Option<Relevance> {
        let fields: Vec<(String, u32)> = fields
            .iter()
            .map(|(text, weight)| (text.to_lowercase(), *weight))
            .collect();
        let weights: Vec<u32> = self
            .0
            .iter()
            .filter_map(|word| {
                let found = fields.iter().filter(|(text, _)| text.contains(word));
                found.map(|(_, weight)| *weight).max()
            })
            .collect();
        (!weights.is_empty() && weights.len() * 2 >= self.0.len())
            .then(|| (weights.len(), weights.iter().sum()))
    }
}

/// The `limit` most relevant entries. Equal ones keep their order.
pub(super) fn most_relevant<T>(mut entries: Vec<(Relevance, T)>, limit: usize) -> Vec<T> {
    entries.sort_by_key(|(relevance, _)| Reverse(*relevance));
    entries
        .into_iter()
        .take(limit)
        .map(|(_, entry)| entry)
        .collect()
}

/// Verbs that people use for an HTTP method, so that "create payment" finds
/// `POST /payments` even without a summary.
pub(super) fn method_verbs(method: &str) -> &'static str {
    match method.to_ascii_uppercase().as_str() {
        "GET" => "get list read fetch",
        "POST" => "post create add",
        "PUT" => "put update replace",
        "PATCH" => "patch update edit",
        "DELETE" => "delete remove",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked<'a>(query: &str, endpoints: &[(&'a str, &'a str, &'a str)]) -> Vec<&'a str> {
        let words = QueryWords::new(query);
        let matches = endpoints
            .iter()
            .filter_map(|(method, path, summary)| {
                let fields = [(*path, 4), (*summary, 2), (method_verbs(method), 1)];
                Some((words.relevance(&fields)?, *path))
            })
            .collect();
        most_relevant(matches, 10)
    }

    #[test]
    fn words_match_in_any_field_and_order() {
        let endpoints = [
            ("GET", "/payments", ""),
            ("POST", "/orders", "Create an order"),
            ("POST", "/refunds", "Create a refund of a payment"),
            ("POST", "/payments", ""),
            ("GET", "/health", "Service status"),
        ];
        // Both words first, the path before the summary; one word after them.
        let expected = ["/payments", "/refunds", "/payments", "/orders"];
        for query in ["create payment", "Payments create", "create a payment"] {
            assert_eq!(ranked(query, &endpoints), expected, "{query}");
        }
    }

    #[test]
    fn most_of_the_words_must_match() {
        let endpoints = [
            ("GET", "/payments/{id}/status", ""),
            ("GET", "/devices", ""),
        ];
        assert_eq!(
            ranked("show the payment status", &endpoints),
            ["/payments/{id}/status"]
        );
        assert!(ranked("invoice", &endpoints).is_empty());
        assert!(ranked("the invoice total", &endpoints).is_empty());
    }

    #[test]
    fn short_words_and_paths_can_be_searched() {
        let endpoints = [("GET", "/v2/ip", ""), ("GET", "/v1/devices", "")];
        assert_eq!(ranked("ip", &endpoints), ["/v2/ip"]);
        assert_eq!(ranked("/v1/devices", &endpoints), ["/v1/devices"]);
    }
}
