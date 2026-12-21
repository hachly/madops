// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use napi::bindgen_prelude::AsyncTask;
use napi::{Env, Task};
use napi_derive::napi;

pub struct EmbeddingScores {
    query: Vec<f64>,
    norm: f64,
    embeddings: Vec<String>,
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

impl Task for EmbeddingScores {
    type Output = Option<Vec<f64>>;
    type JsValue = Self::Output;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let mut row = Vec::with_capacity(self.query.len());
        Ok(self
            .embeddings
            .iter()
            .map(|text| self.score(text, &mut row))
            .collect())
    }

    fn resolve(&mut self, _env: Env, result: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(result)
    }
}

#[napi]
pub fn embedding_scores(
    query: Vec<f64>,
    norm: f64,
    embeddings: Vec<String>,
) -> AsyncTask<EmbeddingScores> {
    AsyncTask::new(EmbeddingScores {
        query,
        norm,
        embeddings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_vectors_keep_equal_scores_and_dimension_mismatches_score_zero() {
        let mut task = EmbeddingScores {
            query: vec![1.0, 0.0],
            norm: 1.0,
            embeddings: ["{0.1,0.3}", "{1,3}", "{-1,0}", "{0,0}", "{1}", "{}"]
                .map(String::from)
                .into(),
        };
        let tied = 0.31622776601683794;
        assert_eq!(
            task.compute().unwrap(),
            Some(vec![tied, tied, -1.0, 0.0, 0.0, 0.0])
        );
        task.embeddings.push("{NULL,1}".into());
        assert_eq!(task.compute().unwrap(), None);
    }
}
