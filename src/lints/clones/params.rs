//! What a shared function would have to take for the places where the copies differ.

use std::collections::{BTreeMap, BTreeSet};

use super::names::{
    distinct_paths, is_copy, is_number, plain_type, short_path, short_type, type_parts,
    without_length,
};
use super::order::{can_run_at, is_harmless, is_used_after, only_reads};
use super::render::render;
use super::tree::{Meaning, NodeIndex, Tree};
use super::unify::{Difference, Hole, Shared, Unifier};
use crate::wire::CodeKind;

/// Clippy's limit on the parameters of a function.
pub const MAX_PARAMS: usize = 7;

/// One thing that the copies would pass to the shared function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub need: Need,
    pub a: String,
    pub b: String,
    /// The type of the value, for [`Need::Value`] and [`Need::Computed`].
    pub ty: String,
    /// The place in the first copy; none for a type or a step that it lacks.
    pub at: Option<NodeIndex>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// A constant or a place that the caller has.
    Value,
    /// An expression with a call in it, which would run before the shared code.
    Computed,
    /// A generic parameter.
    Type,
    /// One struct in the place of two that are built from the same fields.
    Struct,
    /// One type of number, in code that computes with it.
    Arithmetic,
    /// A function or closure for a step in the middle.
    Function,
    /// A step that only one copy has.
    Step,
    /// Nothing that a parameter can carry: a pattern, a jump, `&` against `&mut`.
    Impossible,
}

impl Need {
    const fn cost(self) -> u32 {
        match self {
            Self::Value => 1,
            Self::Computed | Self::Type | Self::Struct => 2,
            Self::Function => 3,
            Self::Step => 5,
            Self::Arithmetic => 12,
            Self::Impossible => 1000,
        }
    }
}

impl Param {
    /// Whether one parameter serves both, seen from the same first copy.
    pub fn is_same_place(&self, other: &Self) -> bool {
        match (self.at, other.at) {
            (Some(x), Some(y)) => x == y,
            (None, None) => {
                self.need == other.need
                    && self.a == other.a
                    && (self.need == Need::Type || self.b == other.b)
            }
            _ => false,
        }
    }
}

/// `known` with the parameters that `more` needs too, seen from the same first copy.
pub fn with_params(known: &[Param], more: &[Param]) -> Vec<Param> {
    let mut params = known.to_vec();
    for param in more {
        match params.iter_mut().find(|known| known.is_same_place(param)) {
            Some(known) if known.need < param.need => known.clone_from(param),
            Some(_) => {}
            None => params.push(param.clone()),
        }
    }
    params
}

/// How much the parameters take away from what sharing the code brings.
pub fn total_cost(params: &[Param]) -> u32 {
    params.iter().map(|param| param.need.cost()).sum()
}

/// What two pieces of code share and what a function for both would take, in the cheapest way to
/// read the differences. `compare` runs the comparison; the code starts at `from` in each.
pub fn compare<'t, 'a>(
    a: &'t Tree<'a>,
    b: &'t Tree<'a>,
    from: (NodeIndex, NodeIndex),
    compare: impl Fn(&mut Unifier<'t, 'a>),
) -> (Shared<'a>, Vec<Param>) {
    let finish = |mut unifier: Unifier<'t, 'a>| {
        compare(&mut unifier);
        let shared = unifier.finish();
        let params = params(a, b, &shared, from);
        (shared, params)
    };
    let first = finish(Unifier::new(a, b));
    if !first.0.has_other_calls {
        return first;
    }
    let joined = finish(Unifier::new(a, b).joining_calls());
    if total_cost(&joined.1) < total_cost(&first.1) {
        joined
    } else {
        first
    }
}

/// One parameter for each thing that differs, however often it is used. The shared code starts
/// at `from` in each of them.
fn params(
    a: &Tree<'_>,
    b: &Tree<'_>,
    shared: &Shared<'_>,
    from: (NodeIndex, NodeIndex),
) -> Vec<Param> {
    let trees = (a, b);
    // The first use of each parameter: its place in `params`, and what it takes and gives.
    let mut seen: BTreeMap<_, (usize, Vec<u32>)> = BTreeMap::new();
    let mut params: Vec<Param> = Vec::new();
    for hole in &shared.holes {
        let signature = hole.a.map_or_else(Vec::new, |at| signature_at(trees.0, at));
        let need = need(trees, shared, hole, from);
        let what = (
            meaning((a, from.0), hole.a, hole.what),
            meaning((b, from.1), hole.b, hole.what),
        );
        if let Some((known, first)) = seen.get(&what) {
            // No closure takes a value of another type at each call, and no two closures have one
            // type.
            let takes_closure = signature
                .iter()
                .any(|&ty| trees.0.label_text(ty).contains("{closure}"));
            if let Some(param) = params.get_mut(*known) {
                // What it reads through a `&mut` is up to date.
                if !param.ty.starts_with("&mut ") {
                    param.need = param.need.max(need);
                }
                if param.need < Need::Function
                    && !(hole.a.is_none_or(|at| only_reads(trees.0, at))
                        && hole.b.is_none_or(|at| only_reads(trees.1, at)))
                {
                    // It does something each time.
                    param.need = Need::Function;
                }
                if param.need == Need::Function && (*first != signature || takes_closure) {
                    param.need = Need::Impossible;
                }
            }
        } else {
            seen.insert(what, (params.len(), signature));
            let (a, b) = texts(trees, hole);
            params.push(Param {
                need,
                a,
                b,
                ty: hole
                    .a
                    .map_or_else(String::new, |at| taken_type(trees, at, hole.b)),
                at: hole.a,
            });
        }
    }
    for (a, b) in type_differences(&shared.types) {
        if params.iter().any(|param| param.a == a && param.b == b) {
            continue;
        }
        // The caller borrows it.
        if a.strip_prefix('&') == Some(b.as_str()) || b.strip_prefix('&') == Some(a.as_str()) {
            continue;
        }
        let need = if a.starts_with("&mut") != b.starts_with("&mut") {
            Need::Impossible
        } else if is_number(&a) && is_number(&b) && counts_with(trees.0, &a) {
            Need::Arithmetic
        } else {
            Need::Type
        };
        params.push(Param {
            need,
            a,
            b,
            ty: String::new(),
            at: None,
        });
    }
    params
}

/// What tells two differences apart: the callee or the operator alone, or all of the code. One
/// closure serves several places that differ only in the locals that the shared code gives it.
fn meaning(
    (tree, from): (&Tree<'_>, NodeIndex),
    at: Option<NodeIndex>,
    what: Difference,
) -> Meaning {
    let Some(at) = at else {
        return Vec::new();
    };
    match what {
        Difference::Callee | Difference::Variant | Difference::Operator => {
            vec![(tree.label(at), 0, None, 0)]
        }
        _ => {
            // One `Option` switches all the steps on that ask for it.
            let is_branch = matches!(tree.kind(at), CodeKind::If | CodeKind::Match);
            let asked = tree.kids(at).first().copied();
            let at = asked
                .filter(|_| what == Difference::Extra && is_branch)
                .unwrap_or(at);
            let mut given = Vec::new();
            let mut code = tree.meaning(at);
            for local in code
                .iter_mut()
                .filter_map(|(_, _, local, _)| local.as_mut())
            {
                if tree.is_param(*local) || tree.binder(*local).is_none_or(|at| at < from) {
                    continue;
                }
                let known = given.iter().position(|other| other == local);
                let number = known.unwrap_or_else(|| {
                    given.push(*local);
                    given.len() - 1
                });
                *local = u32::MAX - u32::try_from(number).unwrap_or_default();
            }
            code
        }
    }
}

/// The types that the code at a call takes and gives.
fn signature_at(tree: &Tree<'_>, at: NodeIndex) -> Vec<u32> {
    let taken = tree.kids(at).into_iter().map(|kid| tree.ty(kid));
    std::iter::once(tree.ty(at)).chain(taken).collect()
}

fn taken_type(
    (tree, other): (&Tree<'_>, &Tree<'_>),
    at: NodeIndex,
    at_other: Option<NodeIndex>,
) -> String {
    let theirs = at_other.map_or("", |at| other.ty_text(at));
    // What one copy has itself, the caller can lend.
    if theirs.starts_with('&') && !tree.ty_text(at).starts_with('&') {
        return short_type(theirs);
    }
    if at_other.is_some_and(|theirs| are_behind_pointers((tree, at), (other, theirs))) {
        return format!("&{}", behind(&short_type(tree.ty_text(at))));
    }
    let mut ty = short_type(tree.ty_text(at));
    // Byte strings, and arrays of two lengths, go in as slices.
    let differs = at_other.is_some_and(|at| short_type(other.ty_text(at)) != ty);
    if ty.starts_with("&[u8;") || (differs && (ty.starts_with("&[") || ty.starts_with("Box<["))) {
        ty = without_length(&ty);
    } else if differs && ty.starts_with('[') {
        ty = format!("&{}", without_length(&ty));
    }
    if tree.is_written(at) {
        format!("&mut {ty}")
    } else {
        ty
    }
}

/// What the copies have at the hole, in words that tell them apart.
fn texts((a, b): (&Tree<'_>, &Tree<'_>), hole: &Hole) -> (String, String) {
    let (path_a, path_b) = (named(a, hole.a), named(b, hole.b));
    let whole =
        |tree: &Tree<'_>, at: Option<NodeIndex>| at.map_or_else(String::new, |at| render(tree, at));
    let texts = match hole.what {
        Difference::Callee | Difference::Variant | Difference::Operator => {
            (short_path(path_a), short_path(path_b))
        }
        _ => (whole(a, hole.a), whole(b, hole.b)),
    };
    tell_apart(texts, (path_a, path_b))
}

/// The two texts, or longer ones from the paths behind them when they read the same.
fn tell_apart(texts: (String, String), paths: (&str, &str)) -> (String, String) {
    if texts.0 != texts.1 {
        return texts;
    }
    let (a, b) = distinct_paths(paths.0, paths.1);
    if a == b {
        let another = format!("another {}", texts.1);
        (texts.0, another)
    } else {
        (a, b)
    }
}

/// The path or operator that the node is about.
fn named<'a>(tree: &Tree<'a>, at: Option<NodeIndex>) -> &'a str {
    at.filter(|&at| {
        matches!(
            tree.kind(at),
            CodeKind::Call
                | CodeKind::FunctionPath
                | CodeKind::Constant
                | CodeKind::Build
                | CodeKind::Binary
                | CodeKind::AssignOp
                | CodeKind::Unary
        )
    })
    .map_or("", |at| tree.text(at))
}

fn need(
    (a, b): (&Tree<'_>, &Tree<'_>),
    shared: &Shared<'_>,
    hole: &Hole,
    from: (NodeIndex, NodeIndex),
) -> Need {
    let any = |test: &dyn Fn(&Tree<'_>, NodeIndex) -> bool| {
        hole.a.is_some_and(|at| test(a, at)) || hole.b.is_some_and(|at| test(b, at))
    };
    let jumps = any(&|tree, at| tree.jumps(at, &|_| true));
    // The caller cannot compute it before the shared code runs, or each round of a loop takes one.
    let is_late = [(a, from.0, hole.a), (b, from.1, hole.b)]
        .into_iter()
        .filter_map(|(tree, from, at)| Some((tree, from, at?)))
        .any(|(tree, from, at)| {
            let is_used_up = tree.kind(at) != CodeKind::Constant
                && !tree.is_copy(tree.ty_text(at))
                && tree.is_moved(at)
                && tree
                    .ancestors(at)
                    .take_while(|&above| above >= from)
                    .any(|above| {
                        matches!(
                            tree.kind(above),
                            CodeKind::Loop | CodeKind::While | CodeKind::For
                        )
                    });
            is_used_up || (!tree.is_written(at) && !can_run_at(tree, from, at, &[]))
        });
    let is_item = any(&|tree, at| tree.kind(at) == CodeKind::Item && !tree.is_value(at));
    match hole.what {
        Difference::Local | Difference::Pattern => Need::Impossible,
        Difference::Extra | Difference::Value if is_item => Need::Impossible,
        Difference::Extra | Difference::Value if jumps => Need::Impossible,
        Difference::Extra | Difference::Value if any(&names_for_others) => Need::Impossible,
        Difference::Extra => Need::Step,
        // `Kind::Fast` without fields is a constant.
        Difference::Variant if !any(&has_parts) && !has_two_types((a, b), hole) => Need::Value,
        Difference::Variant if any(&is_struct_literal) && has_two_types((a, b), hole) => {
            Need::Struct
        }
        // One of the two would run the right side at times only.
        Difference::Operator if any(&|tree, at| skips(tree, at)) => Need::Impossible,
        Difference::Callee | Difference::Variant | Difference::Operator => Need::Function,
        Difference::Field | Difference::Value
            if hole.is_inner || is_late || needs_owner(a, shared, hole) =>
        {
            Need::Function
        }
        // No parameter has two types, unless a generic one is needed anyway.
        _ if !is_one_type((a, b), shared, hole) => Need::Impossible,
        Difference::Value if any(&calls) => Need::Computed,
        Difference::Literal | Difference::Field | Difference::Value => Need::Value,
    }
}

/// Whether the operator may leave out its right side, which does more than read.
fn skips(tree: &Tree<'_>, at: NodeIndex) -> bool {
    matches!(tree.text(at), "&&" | "||")
        && tree
            .kids(at)
            .last()
            .is_some_and(|&right| !is_harmless(tree, right))
}

fn is_one_type((a, b): (&Tree<'_>, &Tree<'_>), shared: &Shared<'_>, hole: &Hole) -> bool {
    let (Some(x), Some(y)) = (hole.a, hole.b) else {
        return true;
    };
    let are_lent = are_behind_pointers((a, x), (b, y));
    let (x, y) = (a.ty_text(x), b.ty_text(y));
    let known = type_differences(&shared.types);
    are_lent
        || without_length(x) == without_length(y)
        || fits(x, y)
        || fits(y, x)
        || type_differences(&BTreeSet::from([(x, y)])).is_subset(&known)
}

/// Whether the code only looks at a `T` in both copies, which one of them keeps in an `Arc` or the
/// like: a `&T` serves both.
fn are_behind_pointers((a, x): (&Tree<'_>, NodeIndex), (b, y): (&Tree<'_>, NodeIndex)) -> bool {
    let is_lent = |tree: &Tree<'_>, at| !tree.is_moved(at) && !tree.is_written(at);
    let (ours, theirs) = (short_type(a.ty_text(x)), short_type(b.ty_text(y)));
    ours != theirs && behind(&ours) == behind(&theirs) && is_lent(a, x) && is_lent(b, y)
}

/// The type of the value that pointers to it lead to.
fn behind(ty: &str) -> &str {
    let inner = ["Arc<", "Rc<", "Box<"]
        .iter()
        .find_map(|start| ty.strip_prefix(start)?.strip_suffix('>'));
    inner.map_or(ty, behind)
}

/// Whether a value of the type `ours` can go in where `theirs` is wanted: a `&String` can be a
/// `&str`, and a generic parameter takes all.
pub fn fits(ours: &str, theirs: &str) -> bool {
    let bare = |ty: &str| {
        let ty = short_type(ty.trim_start_matches("&mut ").trim_start_matches('&'));
        match ty.as_str() {
            "String" | "Cow<str>" => "str".to_owned(),
            "PathBuf" | "Cow<Path>" => "Path".to_owned(),
            _ => match ty.strip_prefix("Vec<").and_then(|ty| ty.strip_suffix('>')) {
                Some(item) => format!("[{item}]"),
                None => without_length(&ty),
            },
        }
    };
    let is_lent = theirs.starts_with('&');
    theirs.contains('$')
        || short_type(ours) == short_type(theirs)
        || (is_lent && bare(ours) == bare(theirs))
}

/// Whether the code after a `let` uses what it binds.
fn names_for_others(tree: &Tree<'_>, at: NodeIndex) -> bool {
    tree.binds(at)
        .any(|local| is_used_after(tree, at, tree.end(at), local))
}

fn has_parts(tree: &Tree<'_>, at: NodeIndex) -> bool {
    !tree.kids(at).is_empty() || tree.ty_text(at).contains("{closure")
}

fn is_struct_literal(tree: &Tree<'_>, at: NodeIndex) -> bool {
    tree.kids(at)
        .first()
        .is_some_and(|&first| tree.kind(first) == CodeKind::FieldInit)
}

fn has_two_types((a, b): (&Tree<'_>, &Tree<'_>), hole: &Hole) -> bool {
    hole.a.map(|at| a.ty(at)) != hole.b.map(|at| b.ty(at))
}

/// Whether the place at the hole is part of a value that the shared code needs as well while
/// one of them writes, so that a caller cannot lend both.
fn needs_owner(tree: &Tree<'_>, shared: &Shared<'_>, hole: &Hole) -> bool {
    let Some((at, owner)) = hole.a.and_then(|at| Some((at, tree.base_local(at)?))) else {
        return false;
    };
    let holes: Vec<NodeIndex> = shared.holes.iter().filter_map(|hole| hole.a).collect();
    // `*bounds` beside `bounds`: the caller would lend one while it reads the other.
    let is_part = |part: NodeIndex, whole: NodeIndex| {
        let part = tree.meaning(part);
        (tree.within(whole).skip(1)).any(|at| tree.meaning(at) == part)
    };
    if holes.iter().any(|&other| {
        (tree.is_written(at) || tree.is_written(other))
            && (is_part(other, at) || is_part(at, other))
    }) {
        return true;
    }
    let ty = tree.ty_text(at);
    let is_copy = is_copy(ty) || ty.starts_with('&');
    let written = tree.is_written(at);
    tree.within(tree.body())
        .filter(|&other| tree.kind(other) == CodeKind::Local && tree.local(other) == Some(owner))
        .filter(|&other| !tree.ancestors(other).any(|above| holes.contains(&above)))
        .any(|other| {
            written
                || (!is_copy && (tree.is_written(other) || tree.ty_text(other).starts_with("&mut")))
        })
}

/// Whether the code calls something, so that the caller would compute it at another time.
fn calls(tree: &Tree<'_>, at: NodeIndex) -> bool {
    tree.within(at).any(|at| {
        matches!(
            tree.kind(at),
            CodeKind::Call | CodeKind::CallValue | CodeKind::Await
        )
    })
}

/// The smallest types that differ, shortened: `Vec<a::A>` against `Vec<b::B>` is `A` against
/// `B`. A type that has no name of its own follows from the others.
pub fn type_differences(types: &BTreeSet<(&str, &str)>) -> BTreeSet<(String, String)> {
    let nameless = |text: &str| text == "!" || text.contains("{closure}") || text.contains("impl ");
    let mut found = BTreeSet::new();
    for &(x, y) in types {
        if nameless(x) || nameless(y) {
            continue;
        }
        let (x, y) = (plain_type(x), plain_type(y));
        // `&A` against `&B` and `&mut A` against `&mut B` are `A` against `B`.
        let bare = ["&mut ", "&"]
            .into_iter()
            .find_map(|mark| x.strip_prefix(mark).zip(y.strip_prefix(mark)));
        let (x, y) = bare.unwrap_or((&x, &y));
        let (parts_x, parts_y) = (type_parts(x), type_parts(y));
        if parts_x.len() == parts_y.len() {
            found.extend(
                parts_x
                    .iter()
                    .zip(&parts_y)
                    .filter(|(p, q)| p != q)
                    .map(|(p, q)| tell_apart((short_type(p), short_type(q)), (p, q))),
            );
        } else {
            found.insert((short_type(x), short_type(y)));
        }
    }
    found
}

/// Whether the code computes with the number type or writes values of it, which generic code
/// cannot do without a trait for it.
fn counts_with(tree: &Tree<'_>, ty: &str) -> bool {
    let of_type = |at: NodeIndex| tree.ty_text(at).trim_start_matches('&') == ty;
    let works_on = |at: NodeIndex| tree.kids(at).into_iter().any(of_type);
    tree.all().any(|at| match tree.kind(at) {
        CodeKind::Literal => of_type(at),
        CodeKind::Unary => tree.text(at) != "*" && of_type(at),
        CodeKind::Cast => of_type(at) || works_on(at),
        CodeKind::AssignOp => works_on(at),
        CodeKind::Binary => {
            !matches!(tree.text(at), "==" | "!=" | "<" | "<=" | ">" | ">=") && works_on(at)
        }
        _ => false,
    })
}
