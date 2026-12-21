// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base_core::tenant::PrincipalKind;
use madops_base_core::tool::Tool;
use madops_base_schema::EditDistance;

use madops_base_core::collate::locale_compare;

use crate::hidden::{hidden_from, hidden_from_everyone};

pub struct Registry {
    tools: Vec<Arc<Tool>>,
    by_name: BTreeMap<&'static str, Arc<Tool>>,
    dangling: Vec<String>,
}

impl Registry {
    pub fn new(tools: Vec<Tool>) -> Result<Self, String> {
        Self::checked(tools, &|tools| tools)
    }

    pub fn checked(tools: Vec<Tool>, wrap: &dyn Fn(Vec<Tool>) -> Vec<Tool>) -> Result<Self, String> {
        let tools: Vec<Arc<Tool>> = tools.into_iter().map(Arc::new).collect();
        let mut by_name: BTreeMap<&'static str, Arc<Tool>> = BTreeMap::new();
        let mut problems = Vec::new();
        for tool in &tools {
            if by_name.contains_key(tool.name) {
                problems.push(format!("{}: registered twice", tool.name));
            }
            by_name.insert(tool.name, tool.clone());
        }
        let mut refuses = !problems.is_empty();
        let mut dangling = Vec::new();
        let named: BTreeMap<String, &Tool> = by_name.iter().map(|(name, tool)| ((*name).to_owned(), tool.as_ref())).collect();
        for tool in &tools {
            let found = crate::checks::check_tool(tool, &by_name, &named);
            refuses |= found.refuses;
            problems.extend(found.lines);
            dangling.extend(found.dangling);
        }
        let mut across = crate::checks::mcp_name_problems(&tools);
        across.extend(crate::checks::attempt_limit_problems(&tools));
        refuses |= !across.is_empty();
        problems.extend(across);
        drop(tools);
        if refuses {
            return Err(format!("Invalid tool definitions:\n- {}", problems.join("\n- ")));
        }
        let by_name: BTreeMap<&'static str, Arc<Tool>> = wrap(by_name.into_values().map(Arc::unwrap_or_clone).collect()).into_iter().map(|tool| (tool.name, Arc::new(tool))).collect();
        let tools = by_name.values().cloned().collect();
        Ok(Self { tools, by_name, dangling })
    }

    pub fn dangling(&self) -> &[String] {
        &self.dangling
    }

    pub fn tools(&self) -> &[Arc<Tool>] {
        &self.tools
    }

    pub fn get(&self, name: &str) -> Option<Arc<Tool>> {
        self.by_name.get(name).cloned()
    }

    pub fn closest(&self, name: &str, limit: usize, kind: Option<PrincipalKind>) -> Vec<String> {
        let mut query = EditDistance::new(name);
        let mut candidates: Vec<_> = self.tools.iter()
            .filter(|tool| !kind.map_or_else(|| hidden_from_everyone(tool), |kind| hidden_from(tool, kind)))
            .map(|tool| (query.lower_bound(tool.name), tool.name))
            .collect();
        candidates.sort_by_key(|&(bound, _)| bound);
        let mut best: Vec<(usize, &str)> = Vec::new();
        for (bound, candidate) in candidates {
            if best.len() == limit && best.last().is_none_or(|&(distance, _)| bound > distance) {
                break;
            }
            let distance = query.distance(candidate);
            let at = best.partition_point(|&(d, other)| d.cmp(&distance).then_with(|| locale_compare(other, candidate)).is_le());
            if at < limit {
                best.insert(at, (distance, candidate));
                best.truncate(limit);
            }
        }
        best.into_iter().map(|(_, name)| name.to_owned()).collect()
    }
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    EditDistance::new(a).distance(b)
}
