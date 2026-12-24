//! Brings two ways to write one thing to one form, without a change in what the code does. On
//! real code no other rewrite made the rules find more: `return` at the end, `let .. else`,
//! `then`, `?` by hand, turned conditions, and `iter()` in a `for` were tried.

use korsai::wire::CodeKind;

use super::tree::{Labels, NO_TYPE, Tree};

/// A block that only holds an expression is the expression.
pub(super) fn block(labels: &Labels<'_>, mut tree: Tree) -> Tree {
    if tree.kids.len() > 1 {
        return tree;
    }
    match tree.kids.pop() {
        Some(only) if stands_alone(labels, &tree, &only) => only,
        kept => {
            tree.kids.extend(kept);
            tree
        }
    }
}

fn stands_alone(labels: &Labels<'_>, block: &Tree, only: &Tree) -> bool {
    let is_statement = matches!(
        labels.kind(only.label),
        CodeKind::Let | CodeKind::LetElse | CodeKind::Item
    );
    !is_statement && (only.ty == block.ty || labels.text(only.ty) == "!")
}

/// `{ value }` as an operand: the braces end what the value makes on the way, such as a lock guard,
/// before the next operand runs.
pub(super) fn braced(labels: &mut Labels<'_>, value: Tree) -> Tree {
    if labels.kind(value.label) == CodeKind::Block || !holds_temporary(labels, &value) {
        return value;
    }
    Tree {
        label: labels.id(CodeKind::Block, ""),
        ty: value.ty,
        local: None,
        span: value.span,
        kids: vec![value],
    }
}

/// `if let P(x) = e { a } else { b }` as `match e { P(x) => a, _ => b }`.
pub(super) fn conditional(labels: &mut Labels<'_>, mut tree: Tree) -> Tree {
    let [condition, then, rest @ ..] = tree.kids.as_slice() else {
        return tree;
    };
    let (CodeKind::LetCondition, [pat, value]) =
        (labels.kind(condition.label), condition.kids.as_slice())
    else {
        return tree;
    };
    // An `if let` drops the temporaries of its scrutinee before the `else`.
    if is_made(labels, value) || holds_temporary(labels, value) {
        return tree;
    }
    let empty = Tree {
        label: labels.id(CodeKind::Block, ""),
        ty: tree.ty,
        local: None,
        span: tree.span.shrink_to_hi(),
        kids: Vec::new(),
    };
    let otherwise = rest.first().cloned().unwrap_or(empty);
    let wild = Tree {
        label: labels.id(CodeKind::Pattern, "_"),
        ty: value.ty,
        local: None,
        span: otherwise.span.shrink_to_lo(),
        kids: Vec::new(),
    };
    let label = labels.id(CodeKind::Arm, "");
    let arm = |pat: Tree, body: Tree| Tree {
        label,
        ty: NO_TYPE,
        local: None,
        span: pat.span.to(body.span),
        kids: vec![pat, body],
    };
    tree.kids = vec![
        value.clone(),
        arm(pat.clone(), then.clone()),
        arm(wild, otherwise),
    ];
    tree.label = labels.id(CodeKind::Match, "");
    tree
}

/// Whether the code makes a value on the way whose drop has an effect, such as a lock guard: it
/// lives as long as the scrutinee it is in.
pub(super) fn holds_temporary(labels: &Labels<'_>, tree: &Tree) -> bool {
    tree.kids
        .iter()
        .any(|kid| is_made(labels, kid) || holds_temporary(labels, kid))
}

/// Whether the expression itself makes such a value.
fn is_made(labels: &Labels<'_>, tree: &Tree) -> bool {
    matches!(
        labels.kind(tree.label),
        CodeKind::Call
            | CodeKind::CallValue
            | CodeKind::Try
            | CodeKind::Await
            | CodeKind::Build
            | CodeKind::Macro
    ) && labels.is_dropped(tree.ty)
}
