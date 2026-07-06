use std::collections::{BTreeMap, BTreeSet};

use crate::config::UpstreamConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamAction {
    Stop(String),
    Start(String),
    Restart(String),
}

pub fn plan_upstream_reload(
    active: &BTreeSet<String>,
    old: &BTreeMap<String, UpstreamConfig>,
    new: &BTreeMap<String, UpstreamConfig>,
) -> Vec<UpstreamAction> {
    let namespaces: BTreeSet<String> = old.keys().chain(new.keys()).cloned().collect();
    let mut actions = Vec::new();

    for namespace in namespaces {
        let old_cfg = old.get(&namespace);
        let new_cfg = new.get(&namespace);
        let is_active = active.contains(&namespace);
        let should_run = new_cfg.is_some_and(UpstreamConfig::enabled);

        // Active state matters because failed/auth-required upstreams may exist in config but not in the router.
        if is_active && !should_run {
            actions.push(UpstreamAction::Stop(namespace));
            continue;
        }

        if !is_active && should_run {
            actions.push(UpstreamAction::Start(namespace));
            continue;
        }

        if is_active && should_run && old_cfg != new_cfg {
            // Config changed for an already-running upstream, so recreate the transport.
            actions.push(UpstreamAction::Restart(namespace));
        }
    }

    actions
}
