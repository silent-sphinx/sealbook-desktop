//! The unlocked vault's model, with the trash state worked out once per snapshot.

use std::collections::HashSet;
use std::ops::Deref;
use std::sync::Arc;

use sealbook_core::{trash_roots, TrashNode, TrashRoot};
use sealbook_vault::{trash, VaultModel};

#[derive(Default)]
pub struct Live {
    model: Arc<VaultModel>,
    nodes: Vec<TrashNode>,
    hidden: HashSet<String>,
}

impl Live {
    pub fn new(model: Arc<VaultModel>) -> Self {
        let nodes = trash::nodes(&model);
        let hidden = sealbook_core::trash_hidden(&nodes);
        Self {
            model,
            nodes,
            hidden,
        }
    }

    /// Ids left out of the live views, because they or something above them
    /// is in the trash.
    pub fn hidden(&self) -> &HashSet<String> {
        &self.hidden
    }

    /// What the trash lists. Read against `now_secs` each time so the days
    /// left stay current while a snapshot is on screen.
    pub fn trash_roots(&self, now_secs: i64) -> Vec<TrashRoot> {
        trash_roots(&self.nodes, now_secs)
    }
}

impl Deref for Live {
    type Target = VaultModel;

    fn deref(&self) -> &VaultModel {
        &self.model
    }
}
