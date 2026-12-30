//! A function's code tree with what the comparison needs to know about each node.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::names::{is_copy, is_method, may_borrow};
use crate::facts::{Code, CodeBase, ItemId};
use crate::wire::{CodeFlags, CodeKind, SILENT_BORROW, StableHash, StatementAt};

/// The place of a node in its tree, where each node comes before its children.
pub type NodeIndex = usize;

/// The label, type, local and extent of each node of some code: equal for the same code about the
/// same locals.
pub type Meaning = Vec<(u32, u32, Option<u32>, usize)>;

/// The function itself.
pub const ROOT: NodeIndex = 0;

struct Node {
    kind: CodeKind,
    label: u32,
    ty: u32,
    line: u32,
    /// The number of the local that a leaf uses or binds.
    local: Option<u32>,
    /// The node after the subtree.
    end: NodeIndex,
    parent: NodeIndex,
    /// Equal for trees that differ in locals, literals and types only.
    shape: u64,
    /// How many expressions the subtree has.
    size: u32,
    /// How many of them do something: a call, a branch, an operator.
    logic: u32,
}

/// What a tree has where it has no node.
const NOTHING: Node = Node {
    kind: CodeKind::Other,
    label: 0,
    ty: 0,
    line: 0,
    local: None,
    end: 0,
    parent: ROOT,
    shape: 0,
    size: 0,
    logic: 0,
};

/// Trees are ordered by their functions.
pub struct Tree<'a> {
    pub item: ItemId,
    pub flags: CodeFlags,
    /// The label that calls of the function carry.
    pub token: u32,
    base: &'a CodeBase,
    code: &'a Code,
    habits: Arc<Habits<'a>>,
    nodes: Vec<Node>,
    /// Where each local is bound.
    binders: FxHashMap<u32, NodeIndex>,
    /// The locals that something uses.
    used: FxHashSet<u32>,
    statements: FxHashMap<NodeIndex, StatementAt>,
}

impl PartialEq for Tree<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.item == other.item
    }
}

impl Eq for Tree<'_> {}

impl PartialOrd for Tree<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Tree<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.item.cmp(&other.item)
    }
}

/// Whether the node has the type of what is in it, or that of a jump, so that its own type
/// says nothing new.
pub fn has_type_of_parts(kind: CodeKind) -> bool {
    matches!(
        kind,
        CodeKind::Pattern
            | CodeKind::Block
            | CodeKind::If
            | CodeKind::Match
            | CodeKind::Loop
            | CodeKind::Unsafe
            | CodeKind::Return
    )
}

/// Whether the node counts as an expression.
fn is_expression(kind: CodeKind) -> bool {
    !matches!(
        kind,
        CodeKind::Type
            | CodeKind::Context
            | CodeKind::Function
            | CodeKind::Binding
            | CodeKind::FieldInit
            | CodeKind::TypeArgument
            | CodeKind::Arm
            | CodeKind::LetCondition
            | CodeKind::Block
            | CodeKind::Let
            | CodeKind::LetElse
            | CodeKind::Item
            | CodeKind::Pattern
    )
}

/// What calls of the workspace's own functions do besides giving a value, found in their code.
#[derive(Debug, Default)]
pub struct Habits<'a> {
    /// The paths of functions that only compute a value.
    pub plain: FxHashSet<&'a str>,
    /// The labels of calls that read a clock.
    pub timing: FxHashSet<u32>,
    /// The labels of calls that may panic.
    pub panicking: FxHashSet<u32>,
    /// The types that code takes by value from behind a `&`, which only `Copy` allows.
    pub copies: FxHashSet<&'a str>,
    /// The types that a hand-written `From`, `Default` or `FromStr` with an effect makes.
    pub busy: FxHashSet<&'a str>,
}

impl<'a> Tree<'a> {
    pub fn new(base: &'a CodeBase, code: &'a Code) -> Self {
        let nodes = code
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let kind = base.kind(node.label);
                let local =
                    matches!(kind, CodeKind::Local | CodeKind::Binding).then_some(node.below);
                let below = local.map_or(node.below as usize, |_| 0);
                Node {
                    kind,
                    label: node.label,
                    ty: node.ty,
                    line: node.line,
                    local,
                    end: index + 1 + below,
                    ..NOTHING
                }
            })
            .collect();
        let mut tree = Self {
            item: code.item,
            flags: code.flags,
            token: code.token,
            base,
            code,
            habits: Arc::default(),
            nodes,
            binders: FxHashMap::default(),
            used: FxHashSet::default(),
            statements: code
                .statements
                .iter()
                .map(|&at| (at.0 as usize, at))
                .collect(),
        };
        tree.measure();
        tree
    }

    /// Takes what is known about the functions that the code calls.
    pub fn learn(&mut self, habits: &Arc<Habits<'a>>) {
        self.habits = Arc::clone(habits);
    }

    /// Whether the function that is called or named there is known to only compute a value.
    pub fn is_plain(&self, call: NodeIndex) -> bool {
        self.habits.plain.contains(self.text(call))
    }

    /// Whether the function that is called there is known to read a clock.
    pub fn is_timing(&self, call: NodeIndex) -> bool {
        self.habits.timing.contains(&self.label(call))
    }

    /// Whether the function that is called there is known to panic at times.
    pub fn is_panicking(&self, call: NodeIndex) -> bool {
        self.habits.panicking.contains(&self.label(call))
    }

    /// Whether the type is known to be `Copy`.
    pub fn is_copy(&self, ty: &str) -> bool {
        is_copy(ty) || self.habits.copies.contains(ty)
    }

    /// Whether the workspace makes values of the type `ty` in a way that does more.
    pub fn is_busy(&self, ty: &str) -> bool {
        self.habits.busy.contains(ty)
    }

    /// Reads calls of one function as calls of another that does the same.
    pub fn rename_calls(&mut self, stands_for: &FxHashMap<u32, u32>) {
        let mut renamed = false;
        for node in &mut self.nodes {
            if let Some(&other) = stands_for.get(&node.label) {
                node.label = other;
                renamed = true;
            }
        }
        if renamed {
            self.measure();
        }
    }

    /// Fills in what a node says about the ones below it.
    fn measure(&mut self) {
        for index in (ROOT..self.nodes.len()).rev() {
            let node = self.node(index);
            let (kind, label, local) = (node.kind, node.label, node.local);
            let kids = self.kids(index);
            let silent = kind == CodeKind::Borrow && self.text(index) == SILENT_BORROW;
            let mut size = u32::from(is_expression(kind) && !silent);
            let mut logic = u32::from(self.does_work(index, &kids));
            let mut shape = StableHash::new().bytes(&[kind as u8]);
            // What a `let` drops follows from the type of its value.
            let is_let = matches!(kind, CodeKind::Let | CodeKind::LetElse);
            if local.is_none() && kind != CodeKind::Literal && !is_let {
                shape = shape.bytes(&label.to_le_bytes());
            }
            for &kid in &kids {
                size += self.size(kid);
                logic += self.logic(kid);
                shape = shape.bytes(&self.shape(kid).to_le_bytes());
                if let Some(kid) = self.nodes.get_mut(kid) {
                    kid.parent = index;
                }
            }
            if let Some(local) = local {
                if kind == CodeKind::Binding {
                    self.binders.insert(local, index);
                } else {
                    self.used.insert(local);
                }
            }
            if let Some(node) = self.nodes.get_mut(index) {
                node.size = size;
                node.logic = logic;
                node.shape = shape.finish();
            }
        }
    }

    fn node(&self, index: NodeIndex) -> &Node {
        self.nodes.get(index).unwrap_or(&NOTHING)
    }

    /// Every node of the tree.
    pub fn all(&self) -> std::ops::Range<NodeIndex> {
        ROOT..self.nodes.len()
    }

    /// The nodes of a subtree, `index` first.
    pub fn within(&self, index: NodeIndex) -> std::ops::Range<NodeIndex> {
        index..self.end(index)
    }

    /// The node after the subtree of `index`.
    pub fn end(&self, index: NodeIndex) -> NodeIndex {
        self.node(index).end
    }

    pub fn kind(&self, index: NodeIndex) -> CodeKind {
        self.node(index).kind
    }

    pub fn label(&self, index: NodeIndex) -> u32 {
        self.node(index).label
    }

    pub fn text(&self, index: NodeIndex) -> &'a str {
        self.base.text(self.label(index))
    }

    pub fn label_text(&self, label: u32) -> &'a str {
        self.base.text(label)
    }

    pub fn ty(&self, index: NodeIndex) -> u32 {
        self.node(index).ty
    }

    pub fn ty_text(&self, index: NodeIndex) -> &'a str {
        self.base.text(self.ty(index))
    }

    pub fn shape(&self, index: NodeIndex) -> u64 {
        self.node(index).shape
    }

    pub fn size(&self, index: NodeIndex) -> u32 {
        self.node(index).size
    }

    pub fn logic(&self, index: NodeIndex) -> u32 {
        self.node(index).logic
    }

    /// What tells the code from other code of the function, whatever its text looks like.
    pub fn meaning(&self, index: NodeIndex) -> Meaning {
        self.within(index)
            .map(|at| {
                let node = self.node(at);
                (node.label, node.ty, node.local, node.end - at)
            })
            .collect()
    }

    pub fn kids(&self, index: NodeIndex) -> Vec<NodeIndex> {
        let end = self.end(index);
        let first = (index + 1 < end).then_some(index + 1);
        std::iter::successors(first, |&kid| Some(self.end(kid)).filter(|&next| next < end))
            .collect()
    }

    /// The one child of a node that has no other.
    pub fn only_kid(&self, index: NodeIndex) -> Option<NodeIndex> {
        match self.kids(index).as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }

    pub fn parent(&self, index: NodeIndex) -> NodeIndex {
        self.node(index).parent
    }

    /// The node itself and the ones above it, up to the function.
    pub fn ancestors(&self, index: NodeIndex) -> impl Iterator<Item = NodeIndex> + '_ {
        std::iter::successors(Some(index), |&at| {
            (at != ROOT).then(|| self.node(at).parent)
        })
    }

    pub fn body(&self) -> NodeIndex {
        self.kids(ROOT).last().copied().unwrap_or(ROOT)
    }

    pub fn params(&self) -> Vec<NodeIndex> {
        let mut kids = self.kids(ROOT);
        kids.pop();
        kids
    }

    /// The items of the function's body: its statements, or its one expression.
    pub fn body_items(&self) -> Vec<NodeIndex> {
        let body = self.body();
        if self.kind(body) == CodeKind::Block {
            self.kids(body)
        } else {
            vec![body]
        }
    }

    pub fn blocks(&self) -> impl Iterator<Item = NodeIndex> + '_ {
        self.all().filter(|&at| self.kind(at) == CodeKind::Block)
    }

    /// The statement that `index` is in, or is: where it starts and ends, line and column each.
    pub fn statement_extent(&self, index: NodeIndex) -> Option<((u32, u32), (u32, u32))> {
        let (at, &StatementAt(_, column, end_line, end_column)) = self
            .ancestors(index)
            .find_map(|at| Some((at, self.statements.get(&at)?)))?;
        Some(((self.node(at).line, column), (end_line, end_column)))
    }

    /// The number of the local that a leaf uses or binds.
    pub fn local(&self, index: NodeIndex) -> Option<u32> {
        self.node(index).local
    }

    /// Where the local is bound.
    pub fn binder(&self, local: u32) -> Option<NodeIndex> {
        self.binders.get(&local).copied()
    }

    pub fn local_name(&self, local: u32) -> &'a str {
        self.binders
            .get(&local)
            .map_or("_", |&binder| self.text(binder))
    }

    pub fn local_type(&self, local: u32) -> &'a str {
        self.binders
            .get(&local)
            .map_or("", |&binder| self.ty_text(binder))
    }

    pub fn is_used(&self, local: u32) -> bool {
        self.used.contains(&local)
    }

    /// The locals that the code uses.
    pub fn uses(&self, index: NodeIndex) -> impl Iterator<Item = u32> + '_ {
        self.locals_of(index, CodeKind::Local)
    }

    /// The locals that the code binds.
    pub fn binds(&self, index: NodeIndex) -> impl Iterator<Item = u32> + '_ {
        self.locals_of(index, CodeKind::Binding)
    }

    fn locals_of(&self, index: NodeIndex, kind: CodeKind) -> impl Iterator<Item = u32> + '_ {
        self.within(index)
            .filter(move |&at| self.kind(at) == kind)
            .filter_map(|at| self.local(at))
    }

    /// Whether `local` is a parameter of the function.
    pub fn is_param(&self, local: u32) -> bool {
        self.binders
            .get(&local)
            .is_some_and(|&binder| binder < self.body())
    }

    /// How many parameters the body uses.
    pub fn used_params(&self) -> usize {
        self.used
            .iter()
            .filter(|&&local| self.is_param(local))
            .count()
    }

    /// Whether the statement is the last thing that the function does.
    pub fn is_end(&self, statement: NodeIndex) -> bool {
        self.node(statement).parent == self.body() && self.end(statement) == self.end(self.body())
    }

    pub fn has(&self, index: NodeIndex, kind: CodeKind) -> bool {
        self.within(index).any(|at| self.kind(at) == kind)
    }

    /// The value that a local is bound to, or taken from. The parameter of a closure comes from what
    /// the method that takes the closure is called on.
    pub fn source_of(&self, local: u32) -> Option<NodeIndex> {
        let &binder = self.binders.get(&local)?;
        let source = self.ancestors(binder).find_map(|above| {
            let place = match self.kind(above) {
                CodeKind::Match | CodeKind::Call => 0,
                CodeKind::Let | CodeKind::LetElse | CodeKind::LetCondition | CodeKind::For => 1,
                _ => return None,
            };
            self.kids(above).get(place).copied()
        });
        source.filter(|&source| !self.within(source).contains(&binder))
    }

    /// The local that a place such as `list.items[0]` is part of.
    pub fn base_local(&self, place: NodeIndex) -> Option<u32> {
        let mut at = place;
        while matches!(self.kind(at), CodeKind::Field | CodeKind::Index) || self.is_deref(at) {
            at = self.kids(at).first().copied()?;
        }
        self.local(at)
    }

    pub fn is_deref(&self, index: NodeIndex) -> bool {
        self.kind(index) == CodeKind::Unary && self.text(index) == "*"
    }

    /// Whether the code around a use of a local borrows it, or a part of it, for a value that
    /// can hold on to the borrow. What a method gives of a value that borrows itself, such as
    /// an iterator, is taken to come from what that value borrows.
    pub fn is_lent(&self, local: NodeIndex) -> bool {
        let is_owned = !may_borrow(self.ty_text(local));
        let mut part = local;
        for above in self.ancestors(local).skip(1) {
            let is_first = self.kids(above).first() == Some(&part);
            match self.kind(above) {
                CodeKind::Field | CodeKind::Index if is_first => part = above,
                CodeKind::Unary if is_owned && self.is_deref(above) => part = above,
                CodeKind::Borrow => return is_owned || self.text(above) != SILENT_BORROW,
                CodeKind::Call => {
                    return is_owned
                        && is_first
                        && is_method(self.text(above))
                        && may_borrow(self.ty_text(above));
                }
                _ => return false,
            }
        }
        false
    }

    /// Whether the code around the place writes to it or lends it mutably.
    pub fn is_written(&self, place: NodeIndex) -> bool {
        let mut inner = place;
        for above in self.ancestors(place).skip(1) {
            match self.kind(above) {
                // The index is only read.
                CodeKind::Index if self.kids(above).first() != Some(&inner) => return false,
                CodeKind::Field | CodeKind::Index => inner = above,
                CodeKind::Unary if self.is_deref(above) => inner = above,
                CodeKind::Assign | CodeKind::AssignOp => {
                    return self.kids(above).first() == Some(&inner);
                }
                CodeKind::Borrow => return self.text(above) != "&",
                _ => return false,
            }
        }
        false
    }

    /// Whether the code around the place takes the value, and does not only look at it.
    pub fn is_moved(&self, place: NodeIndex) -> bool {
        let above = self.parent(place);
        let is_first = self.kids(above).first() == Some(&place);
        match self.kind(above) {
            CodeKind::Call => !(is_first && is_method(self.text(above))),
            CodeKind::CallValue | CodeKind::Assign => !is_first,
            // A pattern may only borrow its parts.
            CodeKind::Let => (self.kids(above).first())
                .filter(|&&pattern| !self.text(pattern).starts_with("ref"))
                .and_then(|&pattern| self.only_kid(pattern))
                .is_some_and(|name| self.kind(name) == CodeKind::Binding),
            CodeKind::Build
            | CodeKind::FieldInit
            | CodeKind::Return
            | CodeKind::Sequence
            | CodeKind::Try
            | CodeKind::Await => true,
            CodeKind::Block => self.kids(above).last() == Some(&place),
            _ => false,
        }
    }

    /// Whether the code awaits something outside a future of its own.
    pub fn awaits(&self, index: NodeIndex) -> bool {
        match self.kind(index) {
            CodeKind::Await => true,
            CodeKind::Closure => false,
            _ => self.kids(index).into_iter().any(|kid| self.awaits(kid)),
        }
    }

    pub fn returns(&self, index: NodeIndex) -> bool {
        match self.kind(index) {
            CodeKind::Return => true,
            CodeKind::Closure => false,
            _ => self.kids(index).into_iter().any(|kid| self.returns(kid)),
        }
    }

    /// Whether the code leaves a loop around it, or has a `return` or `?` that `leaves` says
    /// leaves the function.
    pub fn jumps(&self, index: NodeIndex, leaves: &impl Fn(NodeIndex) -> bool) -> bool {
        self.jumps_out(index, 0, leaves)
    }

    fn jumps_out(
        &self,
        index: NodeIndex,
        loops: usize,
        leaves: &impl Fn(NodeIndex) -> bool,
    ) -> bool {
        let loops = match self.kind(index) {
            CodeKind::Return | CodeKind::Try if leaves(index) => return true,
            CodeKind::Break | CodeKind::Continue
                if self
                    .text(index)
                    .parse::<usize>()
                    .map_or(true, |depth| depth >= loops) =>
            {
                return true;
            }
            CodeKind::Closure => return false,
            CodeKind::Loop | CodeKind::While | CodeKind::For => loops + 1,
            _ => loops,
        };
        self.kids(index)
            .into_iter()
            .enumerate()
            .any(|(place, kid)| {
                // What a `for` goes over is not in the loop yet.
                let is_before = self.kind(index) == CodeKind::For && place == 1;
                self.jumps_out(kid, loops - usize::from(is_before), leaves)
            })
    }

    /// Whether a function with a copy of the code would do something else: it names an item
    /// inside this function, or this function itself.
    pub fn is_tied(&self, index: NodeIndex) -> bool {
        self.within(index).any(|at| match self.kind(at) {
            CodeKind::Item => true,
            CodeKind::Call | CodeKind::FunctionPath | CodeKind::Constant | CodeKind::Build => {
                let text = self.text(at);
                text == "~itself" || text.starts_with("~::")
            }
            _ => false,
        })
    }

    /// Whether the item inside the function is a `const` or a `static`.
    pub fn is_value(&self, item: NodeIndex) -> bool {
        self.text(item).starts_with("const") || self.text(item).starts_with("static ")
    }

    /// Whether a number or a `bool` is written in the function.
    pub fn has_setting(&self) -> bool {
        self.all().any(|at| {
            let text = self.text(at);
            self.kind(at) == CodeKind::Literal
                && (text.starts_with(|char: char| char.is_ascii_digit())
                    || matches!(text, "true" | "false"))
        })
    }

    /// Whether the function has a `static` of its own that changes, which copies must not
    /// share.
    pub fn has_state(&self) -> bool {
        self.all()
            .any(|at| self.kind(at) == CodeKind::Item && self.text(at).starts_with("state "))
    }

    /// The error types that `?` turns into the function's own in the code.
    pub fn tried_errors(&self, index: NodeIndex) -> BTreeSet<&'a str> {
        self.within(index)
            .filter(|&at| self.kind(at) == CodeKind::Try)
            .filter_map(|at| self.only_kid(at))
            .map(|tried| error_type(self.ty_text(tried)))
            .collect()
    }

    /// The error type of what the function returns; empty for an `Option`.
    pub fn error(&self) -> &'a str {
        error_type(self.ty_text(ROOT))
    }

    /// Whether the function returns `()`.
    pub fn gives_nothing(&self) -> bool {
        self.ty_text(ROOT) == "()"
    }

    /// Whether a call of the function fits whatever the lifetimes around it are: its parameters
    /// share none and ask for nothing, and what it gives borrows nothing.
    pub fn takes_any_lifetimes(&self) -> bool {
        let given = self.ty_text(ROOT);
        if may_borrow(&given.replace("dyn ", "")) {
            return false;
        }
        // The text of a function has the lifetimes of its signature in order, and an owned
        // `dyn Trait` lives for one, `'static` as a rule.
        let mut lifetimes: Vec<&str> = self.text(ROOT).split_whitespace().collect();
        let taken = lifetimes
            .len()
            .saturating_sub(given.matches("dyn ").count());
        let is_owned = lifetimes.split_off(taken).iter().all(|&own| own == "s");
        let are_free = lifetimes
            .iter()
            .all(|one| one.bytes().all(|byte| byte.is_ascii_digit()));
        let count = lifetimes.len();
        lifetimes.sort_unstable();
        lifetimes.dedup();
        is_owned && are_free && lifetimes.len() == count
    }

    pub fn is_async(&self) -> bool {
        self.flags.contains(CodeFlags::ASYNC)
    }

    /// The bounds of the generic parameters.
    pub fn bounds(&self) -> BTreeSet<&'a str> {
        self.context("bound ").collect()
    }

    /// Whether the function is a method that some type has for the trait at the path.
    pub fn implements(&self, path: &str) -> bool {
        self.flags.contains(CodeFlags::TRAIT_IMPL)
            && self
                .code
                .context
                .iter()
                .any(|&label| self.label_text(label) == path)
    }

    /// The code under `cfg`s inside the function, which the tree may lack a part of.
    pub fn inner_gate(&self) -> Option<&'a str> {
        self.context("cfg inside").next()
    }

    /// Whether this function is there in every build that has the other.
    pub fn is_there_with(&self, other: &Self) -> bool {
        let others: BTreeSet<&str> = other.context("cfg(").collect();
        self.context("cfg(").all(|gate| others.contains(gate))
    }

    fn context(&self, start: &'static str) -> impl Iterator<Item = &'a str> {
        let base = self.base;
        self.code
            .context
            .iter()
            .map(|&label| base.text(label))
            .filter(move |text| text.starts_with(start))
    }

    /// Whether the node does something with what it is given. Calls that only turn constants
    /// into other constants, and the steps of a builder, are data.
    fn does_work(&self, index: NodeIndex, kids: &[NodeIndex]) -> bool {
        let text = self.text(index);
        match self.kind(index) {
            CodeKind::Call => {
                let constant = !kids.is_empty() && kids.iter().all(|&kid| self.is_data(kid));
                let builds = kids
                    .first()
                    .is_some_and(|&first| self.ty(first) == self.ty(index) && self.ty(index) != 0)
                    && !["core::", "alloc::", "std::"]
                        .iter()
                        .any(|krate| text.starts_with(krate));
                !constant && !builds && !CONVERSIONS.contains(&text)
            }
            CodeKind::Unary => text != "*",
            CodeKind::CallValue
            | CodeKind::Index
            | CodeKind::Binary
            | CodeKind::Assign
            | CodeKind::AssignOp
            | CodeKind::If
            | CodeKind::Match
            | CodeKind::Loop
            | CodeKind::While
            | CodeKind::For
            | CodeKind::Try
            | CodeKind::Await => true,
            _ => false,
        }
    }

    /// Whether the subtree is made of literals and constants only.
    fn is_data(&self, index: NodeIndex) -> bool {
        self.logic(index) == 0
            && self.within(index).all(|at| {
                !matches!(
                    self.kind(at),
                    CodeKind::Local | CodeKind::Closure | CodeKind::Other
                )
            })
    }

    /// Whether the function only states a value: a method of a trait impl that never
    /// branches, such as a list of examples.
    pub fn is_statement_of_fact(&self) -> bool {
        self.flags.contains(CodeFlags::TRAIT_IMPL)
            && !self.all().any(|at| {
                matches!(
                    self.kind(at),
                    CodeKind::If
                        | CodeKind::Match
                        | CodeKind::Loop
                        | CodeKind::While
                        | CodeKind::For
                        | CodeKind::Try
                )
            })
    }
}

/// `E` of `Result<T, E>`; empty for another type.
fn error_type(text: &str) -> &str {
    let Some(args) = text
        .strip_prefix("core::result::Result<")
        .and_then(|text| text.strip_suffix('>'))
    else {
        return "";
    };
    let mut depth = 0_u32;
    let comma = args.char_indices().find(|&(_, char)| {
        match char {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        char == ',' && depth == 0
    });
    comma
        .and_then(|(at, _)| args.split_at_checked(at + 1))
        .map_or("", |(_, error)| error.trim_start())
}

const CONVERSIONS: [&str; 8] = [
    "~string",
    "core::convert::Into::into",
    "core::convert::From::from",
    "core::clone::Clone::clone",
    "core::default::Default::default",
    "core::convert::AsRef::as_ref",
    "alloc::borrow::ToOwned::to_owned",
    "alloc::string::ToString::to_string",
];
