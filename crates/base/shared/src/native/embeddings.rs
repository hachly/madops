// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE


struct EmbeddingScores {
    query: Vec<f64>,
    norm: f64,
}

impl EmbeddingScores {
    fn score(&self, text: &str, row: &mut Vec<f64>) -> Option<f64> {
        let fields = text.strip_prefix('{')?.strip_suffix('}')?;
        if fields.is_empty() {
            return Some(0.0);
        }
        row.clear();
        let mut maximum = 0.0_f64;
        for field in fields.split(',') {
            let value: f64 = field.parse().ok()?;
            if !value.is_finite() {
                return None;
            }
            maximum = maximum.max(value.abs());
            row.push(value);
        }
        if row.len() != self.query.len() || maximum == 0.0 {
            return Some(0.0);
        }

        // Match Math.hypot's scaled, compensated sum to preserve ties.
        let mut sum = 0.0;
        let mut correction = 0.0;
        let mut dot = 0.0;
        for (&x, &q) in row.iter().zip(&self.query) {
            dot += x * q;
            let scaled = x / maximum;
            let add = scaled * scaled - correction;
            let next = sum + add;
            correction = (next - sum) - add;
            sum = next;
        }
        Some(dot / (sum.sqrt() * maximum * self.norm))
    }
}

pub fn embedding_scores(query: Vec<f64>, norm: f64, embeddings: &[String]) -> Option<Vec<f64>> {
    let scores = EmbeddingScores { query, norm };
    let mut row = Vec::with_capacity(scores.query.len());
    embeddings.iter().map(|text| scores.score(text, &mut row)).collect()
}
