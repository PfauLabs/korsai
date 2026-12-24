//! The code trees of the workspace with one table of labels.

use rustc_hash::FxHashMap;

use super::program::ItemId;
use crate::wire::{CodeFlags, CodeKind, CodeNode, RawCode, RawCodeLabel, StatementAt, TargetKind};

#[derive(Debug, Default)]
pub struct CodeBase {
    pub labels: Vec<RawCodeLabel>,
    pub codes: Vec<Code>,
    /// The place of each function in `codes`.
    places: FxHashMap<ItemId, usize>,
    ids: FxHashMap<RawCodeLabel, u32>,
}

/// The code of a production function; fields as in [`RawCode`], with labels of [`CodeBase`].
#[derive(Debug)]
pub struct Code {
    pub item: ItemId,
    pub flags: CodeFlags,
    /// The compiled target that it is written in, by the place of its facts in the list.
    pub target: (usize, TargetKind),
    pub token: u32,
    pub context: Vec<u32>,
    pub nodes: Vec<CodeNode>,
    pub statements: Vec<StatementAt>,
}

impl CodeBase {
    pub fn kind(&self, label: u32) -> CodeKind {
        self.labels
            .get(label as usize)
            .map_or(CodeKind::Other, |label| label.0)
    }

    pub fn of(&self, item: ItemId) -> Option<&Code> {
        self.codes.get(*self.places.get(&item)?)
    }

    pub fn text(&self, label: u32) -> &str {
        self.labels
            .get(label as usize)
            .map_or("", |label| label.1.as_str())
    }

    /// The labels of one crate as labels of the workspace.
    pub(super) fn translate(&mut self, labels: &[RawCodeLabel]) -> Vec<u32> {
        labels
            .iter()
            .map(|label| {
                if let Some(&id) = self.ids.get(label) {
                    return id;
                }
                let id = u32::try_from(self.labels.len()).unwrap_or(u32::MAX);
                self.labels.push(label.clone());
                self.ids.insert(label.clone(), id);
                id
            })
            .collect()
    }

    /// Adds a function, unless a label or a size in it is out of range.
    pub(super) fn add(
        &mut self,
        item: ItemId,
        target: (usize, TargetKind),
        raw: &RawCode,
        ids: &[u32],
    ) {
        let id = |label: u32| ids.get(label as usize).copied();
        let count = raw.nodes.0.len();
        let nodes: Option<Vec<CodeNode>> = raw
            .nodes
            .0
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let label = id(node.label)?;
                let leaf = matches!(self.kind(label), CodeKind::Local | CodeKind::Binding);
                (leaf || index + (node.below as usize) < count).then_some(CodeNode {
                    label,
                    ty: id(node.ty)?,
                    ..*node
                })
            })
            .collect();
        let (Some(nodes), Some(token)) = (nodes, id(raw.token)) else {
            return;
        };
        self.places.insert(item, self.codes.len());
        self.codes.push(Code {
            item,
            flags: raw.flags,
            target,
            token,
            context: raw.context.iter().filter_map(|&label| id(label)).collect(),
            nodes,
            statements: raw.statements.clone(),
        });
    }
}
