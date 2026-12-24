//! The largest pattern that two pieces of code share, and the places where they differ.

use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use super::names::is_number;
use super::order::{can_stand_at, can_swap, is_fixed, only_names, only_reads};
use super::render::render;
use super::tree::{NodeIndex, ROOT, Tree, has_type_of_parts};
use crate::wire::CodeKind;

/// What differs at a place that both copies have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Difference {
    /// Two literals of one type.
    Literal,
    /// The function that is called.
    Callee,
    Operator,
    /// The field that is read.
    Field,
    /// The struct or variant that is built.
    Variant,
    /// Two whole expressions.
    Value,
    /// Another local than the one the rest of the code maps to.
    Local,
    Pattern,
    /// A statement or an arm that only one copy has.
    Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hole {
    pub what: Difference,
    /// `None` when only the other copy has code here.
    pub a: Option<NodeIndex>,
    pub b: Option<NodeIndex>,
    /// The code here needs a local that the shared code binds, parameters of the function
    /// aside.
    pub is_inner: bool,
}

impl Hole {
    const fn new(what: Difference, a: Option<NodeIndex>, b: Option<NodeIndex>) -> Self {
        Self {
            what,
            a,
            b,
            is_inner: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Shared<'a> {
    /// Expressions that both have.
    pub size: u32,
    /// Those of them that do something.
    pub logic: u32,
    pub holes: Vec<Hole>,
    /// Locals of the first copy and the ones that stand in their place in the second, bound
    /// outside the compared code.
    pub locals: BTreeSet<(u32, u32)>,
    /// Types of the first copy where the second has another.
    pub types: BTreeSet<(&'a str, &'a str)>,
    /// A call has another callee and other arguments too, so that it can be read as one thing
    /// that differs or as several.
    pub has_other_calls: bool,
    /// Something that other code may influence runs earlier in one copy than in the other.
    pub is_reordered: bool,
}

/// The `let` that names each local.
type Names = FxHashMap<u32, NodeIndex>;

pub struct Unifier<'t, 'a> {
    pub a: &'t Tree<'a>,
    pub b: &'t Tree<'a>,
    estimates: FxHashMap<(NodeIndex, NodeIndex), u32>,
    /// Locals bound inside the compared code, both ways.
    bound: FxHashMap<u32, u32>,
    bound_back: FxHashMap<u32, u32>,
    /// Locals that only one copy has and uses once, with the `let` that names each.
    named_a: Names,
    named_b: Names,
    /// Read a call as one difference when more than its callee differs.
    joins_calls: bool,
    /// The functions are compared as a whole, so each parameter stands for one other.
    is_whole: bool,
    shared: Shared<'a>,
}

/// Two items of two lists that go together, with their positions.
#[derive(Debug, Clone, Copy)]
pub struct Pair {
    pub at_a: usize,
    pub at_b: usize,
    pub a: NodeIndex,
    pub b: NodeIndex,
}

/// Lists longer than this pair up by equal shape at their ends only.
const LONG_LIST: usize = 300;

impl<'t, 'a> Unifier<'t, 'a> {
    pub fn new(a: &'t Tree<'a>, b: &'t Tree<'a>) -> Self {
        Self {
            a,
            b,
            estimates: FxHashMap::default(),
            bound: FxHashMap::default(),
            bound_back: FxHashMap::default(),
            named_a: FxHashMap::default(),
            named_b: FxHashMap::default(),
            joins_calls: false,
            is_whole: false,
            shared: Shared::default(),
        }
    }

    pub fn joining_calls(mut self) -> Self {
        self.joins_calls = true;
        self
    }

    fn same_shape(&self, a: NodeIndex, b: NodeIndex) -> bool {
        self.a.shape(a) == self.b.shape(b)
    }

    pub fn same_head(&self, a: NodeIndex, b: NodeIndex) -> bool {
        self.a.kind(a) == self.b.kind(b)
            && (self.a.label(a) == self.b.label(b)
                || matches!(
                    self.a.kind(a),
                    CodeKind::Local | CodeKind::Binding | CodeKind::Let | CodeKind::LetElse
                ))
    }

    /// The part of a sum over the subtree that is the node's own.
    fn own(&self, at: NodeIndex, of: fn(&Tree<'a>, NodeIndex) -> u32) -> u32 {
        let below: u32 = self.a.kids(at).into_iter().map(|kid| of(self.a, kid)).sum();
        of(self.a, at).saturating_sub(below)
    }

    /// About how many expressions the subtrees share, names of locals aside.
    pub fn estimate(&mut self, a: NodeIndex, b: NodeIndex) -> u32 {
        if self.same_shape(a, b) {
            return self.a.size(a);
        }
        if let Some(&known) = self.estimates.get(&(a, b)) {
            return known;
        }
        let shared = if let Some((items_a, items_b)) = self.lists(a, b) {
            let is_block = |kind: CodeKind| kind == CodeKind::Block;
            if self.same_head(a, b) || is_block(self.a.kind(a)) || is_block(self.b.kind(b)) {
                let pairs = self.align(&items_a, &items_b);
                let is_same = self.a.kind(a) == self.b.kind(b);
                self.shared_by(&pairs) + if is_same { self.own(a, Tree::size) } else { 0 }
            } else {
                0
            }
        } else {
            self.estimate_kids(a, b)
        };
        self.estimates.insert((a, b), shared);
        shared
    }

    fn estimate_kids(&mut self, a: NodeIndex, b: NodeIndex) -> u32 {
        let (kids_a, kids_b) = (self.a.kids(a), self.b.kids(b));
        if self.a.kind(a) != self.b.kind(b) || kids_a.len() != kids_b.len() {
            return 0;
        }
        let mut shared: u32 = 0;
        for (&x, &y) in kids_a.iter().zip(&kids_b) {
            shared += self.estimate(x, y);
        }
        if let (&[x1, x2], &[y1, y2]) = (kids_a.as_slice(), kids_b.as_slice())
            && self.commutes(a, b)
        {
            shared = shared.max(self.estimate(x1, y2) + self.estimate(x2, y1));
        }
        if self.same_head(a, b) {
            shared += self.own(a, Tree::size);
        }
        shared
    }

    /// The items of two nodes that line up with gaps: the statements of blocks, where a lone
    /// expression is a block of one, or the arms of two matches after their scrutinees.
    fn lists(&self, a: NodeIndex, b: NodeIndex) -> Option<(Vec<NodeIndex>, Vec<NodeIndex>)> {
        match (self.a.kind(a), self.b.kind(b)) {
            (CodeKind::Block, CodeKind::Block) | (CodeKind::Match, CodeKind::Match) => {
                Some((self.a.kids(a), self.b.kids(b)))
            }
            (CodeKind::Block, CodeKind::Pattern) | (CodeKind::Pattern, CodeKind::Block) => None,
            (CodeKind::Block, _) if !ends_temporary(self.a, a) => Some((self.a.kids(a), vec![b])),
            (_, CodeKind::Block) if !ends_temporary(self.b, b) => Some((vec![a], self.b.kids(b))),
            _ => None,
        }
    }

    /// `a + b` and `b + a` on numbers.
    fn commutes(&self, a: NodeIndex, b: NodeIndex) -> bool {
        self.a.kind(a) == CodeKind::Binary
            && self.a.label(a) == self.b.label(b)
            // They would run in the other order.
            && [(self.a, a), (self.b, b)].into_iter().all(|(tree, at)| {
                matches!(tree.kids(at).as_slice(), &[x, y] if can_swap(tree, x, y))
            })
            && matches!(self.a.text(a), "+" | "*" | "&" | "|" | "^" | "==" | "!=")
            && [(self.a, a), (self.b, b)].into_iter().all(|(tree, at)| {
                tree.kids(at).into_iter().all(|kid| {
                    let ty = tree.ty_text(kid).trim_start_matches('&');
                    is_number(ty) || matches!(ty, "bool" | "char")
                })
            })
    }

    /// The best way to line up two lists, in their order.
    pub fn align(&mut self, a: &[NodeIndex], b: &[NodeIndex]) -> Vec<Pair> {
        let number = |list: &[NodeIndex]| -> Vec<(usize, NodeIndex)> {
            list.iter().copied().enumerate().collect()
        };
        let (all_a, all_b) = (number(a), number(b));
        // Equal ends need no search.
        let same = |(&(at_a, a), &(at_b, b)): (&(usize, NodeIndex), &(usize, NodeIndex))| {
            self.same_shape(a, b).then_some(Pair { at_a, at_b, a, b })
        };
        let mut pairs: Vec<Pair> = all_a.iter().zip(&all_b).map_while(same).collect();
        let (rest_a, rest_b) = (
            all_a.get(pairs.len()..).unwrap_or_default(),
            all_b.get(pairs.len()..).unwrap_or_default(),
        );
        let mut tail: Vec<Pair> = rest_a
            .iter()
            .rev()
            .zip(rest_b.iter().rev())
            .map_while(same)
            .collect();
        tail.reverse();
        let middle = |rest: &[(usize, NodeIndex)]| -> Vec<(usize, NodeIndex)> {
            let count = rest.len().saturating_sub(tail.len());
            rest.iter().take(count).copied().collect()
        };
        let (middle_a, middle_b) = (middle(rest_a), middle(rest_b));
        if middle_a.len().max(middle_b.len()) <= LONG_LIST {
            pairs.extend(self.search(&middle_a, &middle_b));
        }
        pairs.extend(tail);
        pairs
    }

    /// The common subsequence that shares the most expressions.
    fn search(&mut self, a: &[(usize, NodeIndex)], b: &[(usize, NodeIndex)]) -> Vec<Pair> {
        /// The best from a position on, and what to do there.
        #[derive(Clone, Copy, Default)]
        struct Best {
            shared: u32,
            step: Step,
        }
        #[derive(Clone, Copy, Default)]
        enum Step {
            #[default]
            SkipB,
            SkipA,
            Pair,
        }
        // The rows from the last item of `a` up, each from the last item of `b` down.
        let mut rows: Vec<Vec<Best>> = vec![vec![Best::default(); b.len() + 1]];
        for &(_, x) in a.iter().rev() {
            let below = rows.last().cloned().unwrap_or_default();
            let mut row = vec![Best::default()];
            for ((&(_, y), down), diagonal) in b.iter().rev().zip(below.iter().skip(1)).zip(&below)
            {
                let worth = self.pair_worth(x, y);
                let right = row.last().copied().unwrap_or_default();
                let with = if worth == 0 {
                    0
                } else {
                    worth + diagonal.shared
                };
                let shared = with.max(down.shared).max(right.shared);
                let step = if worth > 0 && shared == with {
                    Step::Pair
                } else if shared == down.shared {
                    Step::SkipA
                } else {
                    Step::SkipB
                };
                row.push(Best { shared, step });
            }
            rows.push(row);
        }
        let mut pairs = Vec::new();
        let (mut left_a, mut left_b) = (a.iter(), b.iter());
        loop {
            let (Some(&(at_a, x)), Some(&(at_b, y))) =
                (left_a.as_slice().first(), left_b.as_slice().first())
            else {
                return pairs;
            };
            let best = rows
                .get(left_a.len())
                .and_then(|row| row.get(left_b.len()))
                .copied()
                .unwrap_or_default();
            match best.step {
                Step::Pair => {
                    pairs.push(Pair {
                        at_a,
                        at_b,
                        a: x,
                        b: y,
                    });
                    left_a.next();
                    left_b.next();
                }
                Step::SkipA => {
                    left_a.next();
                }
                Step::SkipB => {
                    left_b.next();
                }
            }
        }
    }

    fn shared_by(&mut self, pairs: &[Pair]) -> u32 {
        pairs.iter().map(|pair| self.estimate(pair.a, pair.b)).sum()
    }

    /// What lining up two list items brings: 0 when they have too little in common to be one
    /// statement that was changed.
    fn pair_worth(&mut self, a: NodeIndex, b: NodeIndex) -> u32 {
        let shared = self.estimate(a, b);
        if self.same_shape(a, b) {
            // Also statements without expressions line up.
            shared.max(1)
        } else if shared * 2 >= self.a.size(a).max(self.b.size(b)) {
            shared
        } else {
            0
        }
    }

    fn hole(&mut self, what: Difference, a: NodeIndex, b: NodeIndex) {
        self.shared.holes.push(Hole::new(what, Some(a), Some(b)));
    }

    fn count(&mut self, a: NodeIndex) {
        self.shared.size += self.own(a, Tree::size);
        self.shared.logic += self.own(a, Tree::logic);
    }

    /// Compares two subtrees and adds what they share to `shared`.
    pub fn unify(&mut self, a: NodeIndex, b: NodeIndex) {
        // `let x = value; f(x)` is `f(value)`.
        let holes = self.shared.holes.len();
        if let Some(value) = self.value_of(self.a, a, |unifier| &mut unifier.named_a) {
            self.unify(value, b);
            self.check_order(holes, (value, b));
            return;
        }
        if let Some(value) = self.value_of(self.b, b, |unifier| &mut unifier.named_b) {
            self.unify(a, value);
            self.check_order(holes, (a, value));
            return;
        }
        let (kind_a, kind_b) = (self.a.kind(a), self.b.kind(b));
        match (kind_a, kind_b) {
            (CodeKind::Binding, CodeKind::Binding) => {
                // Its type matters where it is used.
                if let (Some(x), Some(y)) = (self.a.local(a), self.b.local(b)) {
                    self.bound.insert(x, y);
                    self.bound_back.insert(y, x);
                }
                return;
            }
            (CodeKind::Local, CodeKind::Local) => {
                self.unify_locals(a, b);
                return;
            }
            _ => {}
        }
        if (kind_a != CodeKind::Match || !self.same_shape(a, b))
            && let Some((items_a, items_b)) = self.lists(a, b)
        {
            if kind_a != kind_b && self.estimate(a, b) == 0 {
                self.hole(Difference::Value, a, b);
            } else {
                self.unify_lists(a, &items_a, &items_b);
            }
            return;
        }
        let (kids_a, kids_b) = (self.a.kids(a), self.b.kids(b));
        if kind_a != kind_b || kids_a.len() != kids_b.len() {
            self.whole(a, b);
            return;
        }
        if self.same_head(a, b) {
            if self.are_tests_of_two_types((a, &kids_a), &kids_b) {
                self.unify_tests((a, &kids_a), (b, &kids_b));
                return;
            }
            self.count(a);
            self.types(a, b);
        } else if let Some(what) = self.head_difference(a, b) {
            if what == Difference::Callee {
                self.unify_calls((a, &kids_a), (b, &kids_b));
                return;
            }
            self.hole(what, a, b);
            if let (Difference::Field, &[x], &[y]) = (what, kids_a.as_slice(), kids_b.as_slice())
                && self.a.kind(x) == CodeKind::Local
                && self.b.kind(y) == CodeKind::Local
            {
                // The caller passes the field, so the value that has it does not matter.
                let (types, locals) = (self.shared.types.clone(), self.shared.locals.clone());
                self.unify(x, y);
                (self.shared.types, self.shared.locals) = (types, locals);
                return;
            }
        } else {
            self.whole(a, b);
            return;
        }
        if let (&[x1, x2], &[y1, y2]) = (kids_a.as_slice(), kids_b.as_slice())
            && self.commutes(a, b)
            && self.swapped_fits((x1, x2), (y1, y2))
        {
            self.unify(x1, y2);
            self.unify(x2, y1);
            return;
        }
        for (x, y) in kids_a.into_iter().zip(kids_b) {
            self.unify(x, y);
        }
    }

    fn are_tests_of_two_types(
        &self,
        (a, kids_a): (NodeIndex, &[NodeIndex]),
        kids_b: &[NodeIndex],
    ) -> bool {
        let is_test = self.a.kind(a) == CodeKind::Binary && self.a.ty_text(a) == "bool";
        let types = |tree: &Tree<'_>, kids: &[NodeIndex]| kids.first().map(|&kid| tree.ty(kid));
        is_test && types(self.a, kids_a) != types(self.b, kids_b)
    }

    /// Compares tests of values of two types. When both sides differ, no two parameters can stand
    /// for them, but the whole test can be a closure.
    fn unify_tests(
        &mut self,
        (a, kids_a): (NodeIndex, &[NodeIndex]),
        (b, kids_b): (NodeIndex, &[NodeIndex]),
    ) {
        let before = self.state();
        let holes = self.shared.holes.len();
        self.count(a);
        for (&x, &y) in kids_a.iter().zip(kids_b) {
            self.unify(x, y);
        }
        if self.shared.holes.len() > holes + 1 {
            (self.shared, self.named_a, self.named_b) = before;
            self.whole(a, b);
        }
    }

    /// What a comparison can go back to.
    fn state(&self) -> (Shared<'a>, Names, Names) {
        let (named_a, named_b) = (self.named_a.clone(), self.named_b.clone());
        (self.shared.clone(), named_a, named_b)
    }

    /// Compares calls of two functions: with an argument that differs too, the whole call may.
    fn unify_calls(
        &mut self,
        (a, kids_a): (NodeIndex, &[NodeIndex]),
        (b, kids_b): (NodeIndex, &[NodeIndex]),
    ) {
        let before = self.state();
        let holes = self.shared.holes.len();
        self.hole(Difference::Callee, a, b);
        for (&x, &y) in kids_a.iter().zip(kids_b) {
            self.unify(x, y);
        }
        if self.shared.holes.len() > holes + 1 {
            if self.joins_calls {
                (self.shared, self.named_a, self.named_b) = before;
                self.whole(a, b);
            }
            self.shared.has_other_calls = true;
        }
    }

    /// After code that runs at another place in one copy: what differs in it has to be free to
    /// move as well.
    fn check_order(&mut self, holes: usize, (a, b): (NodeIndex, NodeIndex)) {
        self.shared.is_reordered |= !(is_fixed(self.a, a) && is_fixed(self.b, b));
        if self.shared.holes.len() > holes && !(only_reads(self.a, a) && only_reads(self.b, b)) {
            self.hole(Difference::Local, a, b);
        }
    }

    /// How two nodes of one kind differ themselves, when what is below them is alike: another
    /// function on other arguments is another expression.
    fn head_difference(&mut self, a: NodeIndex, b: NodeIndex) -> Option<Difference> {
        let what = match self.a.kind(a) {
            CodeKind::Literal => Difference::Literal,
            CodeKind::Call | CodeKind::FunctionPath => Difference::Callee,
            CodeKind::Binary | CodeKind::AssignOp | CodeKind::Unary => Difference::Operator,
            CodeKind::Field => Difference::Field,
            CodeKind::Build => Difference::Variant,
            CodeKind::Pattern => Difference::Pattern,
            _ => return None,
        };
        let below = self.a.size(a).saturating_sub(self.own(a, Tree::size));
        (self.estimate(a, b) * 2 >= below).then_some(what)
    }

    fn swapped_fits(&mut self, x: (NodeIndex, NodeIndex), y: (NodeIndex, NodeIndex)) -> bool {
        let straight = self.estimate(x.0, y.0) + self.estimate(x.1, y.1);
        let swapped = self.estimate(x.0, y.1) + self.estimate(x.1, y.0);
        // Of two equal ways, the one where more locals stand for each other.
        let agree = |x: NodeIndex, y: NodeIndex| {
            let used: BTreeSet<u32> = self.b.uses(y).collect();
            self.a
                .uses(x)
                .filter(|local| self.bound.get(local).is_some_and(|to| used.contains(to)))
                .count()
        };
        swapped > straight
            || (swapped == straight
                && agree(x.0, y.1) + agree(x.1, y.0) > agree(x.0, y.0) + agree(x.1, y.1))
    }

    fn whole(&mut self, a: NodeIndex, b: NodeIndex) {
        let pattern = self.a.kind(a) == CodeKind::Pattern || self.b.kind(b) == CodeKind::Pattern;
        let what = if pattern {
            Difference::Pattern
        } else if ends_temporary(self.a, a) || ends_temporary(self.b, b) {
            Difference::Local
        } else {
            Difference::Value
        };
        self.hole(what, a, b);
    }

    fn types(&mut self, a: NodeIndex, b: NodeIndex) {
        let follows = match self.a.kind(a) {
            kind if has_type_of_parts(kind) => true,
            // `None` and `Err(..)` have the type of the place they are for.
            CodeKind::Build => ["core::option::Option::", "core::result::Result::"]
                .iter()
                .any(|path| self.a.text(a).starts_with(path)),
            _ => false,
        };
        if !follows && self.a.ty(a) != self.b.ty(b) {
            let types = (self.a.ty_text(a), self.b.ty_text(b));
            self.shared.types.insert(types);
        }
    }

    fn unify_locals(&mut self, a: NodeIndex, b: NodeIndex) {
        let (Some(x), Some(y)) = (self.a.local(a), self.b.local(b)) else {
            return;
        };
        let fits = match (self.bound.get(&x), self.bound_back.get(&y)) {
            (Some(&to), Some(&from)) => to == y && from == x,
            // Both come from outside the compared code.
            (None, None) => {
                self.shared.locals.insert((x, y));
                if self.is_whole {
                    self.bound.insert(x, y);
                    self.bound_back.insert(y, x);
                }
                true
            }
            _ => false,
        };
        if fits {
            self.count(a);
            self.types(a, b);
        } else {
            self.hole(Difference::Local, a, b);
        }
    }

    fn unify_lists(&mut self, a: NodeIndex, items_a: &[NodeIndex], items_b: &[NodeIndex]) {
        if self.a.kind(a) == CodeKind::Match {
            self.count(a);
        }
        let mut pairs = self.align(items_a, items_b);
        if self.a.kind(a) == CodeKind::Block && pairs.len() > 1 {
            // Two `let`s that changed places look like two that were changed.
            let equal = self.align_equal(items_a, items_b);
            let moved: u32 = self
                .moved(items_a, items_b, &equal)
                .iter()
                .map(|&(x, _)| self.a.size(x))
                .sum();
            if self.shared_by(&equal) + moved > self.shared_by(&pairs) {
                pairs = equal;
            }
        }
        self.unify_aligned(items_a, items_b, &pairs);
    }

    /// Pairs up only items of the same shape.
    fn align_equal(&self, a: &[NodeIndex], b: &[NodeIndex]) -> Vec<Pair> {
        let mut pairs = Vec::new();
        let mut from = 0;
        for (at_a, &x) in a.iter().enumerate() {
            let twin = b
                .iter()
                .enumerate()
                .skip(from)
                .find(|&(_, &y)| self.same_shape(x, y));
            // A `let` whose twin is further down may be the one that moved.
            if let Some((at_b, &y)) = twin.filter(|&(at, _)| at == from || !only_names(self.a, x)) {
                pairs.push(Pair {
                    at_a,
                    at_b,
                    a: x,
                    b: y,
                });
                from = at_b + 1;
            }
        }
        pairs
    }

    /// Statements outside `pairs` that both lists have at different places: `let`s that only
    /// name a value and could stand at either place.
    fn moved(
        &self,
        a: &[NodeIndex],
        b: &[NodeIndex],
        pairs: &[Pair],
    ) -> Vec<(NodeIndex, NodeIndex)> {
        let mut moved: Vec<(NodeIndex, NodeIndex)> = Vec::new();
        for (at_a, &x) in a.iter().enumerate() {
            if pairs.iter().any(|pair| pair.at_a == at_a) || !only_names(self.a, x) {
                continue;
            }
            let twin = b.iter().enumerate().find(|&(at_b, &y)| {
                self.same_shape(x, y)
                    && pairs.iter().all(|pair| pair.at_b != at_b)
                    && moved.iter().all(|&(_, taken)| taken != y)
            });
            let Some((at_b, &y)) = twin else {
                continue;
            };
            // It passes the statements that are before it in one list and after it in the other,
            // and may pass the ones that only one list has.
            let fits_a = a.iter().enumerate().all(|(at, &other)| {
                let passes = pairs
                    .iter()
                    .find(|pair| pair.at_a == at)
                    .map_or(at < at_a, |pair| (at < at_a) != (pair.at_b < at_b));
                !passes || can_swap(self.a, x, other)
            });
            let fits_b = b.iter().enumerate().all(|(at, &other)| {
                let passes = pairs
                    .iter()
                    .find(|pair| pair.at_b == at)
                    .map_or(at < at_b, |pair| (at < at_b) != (pair.at_a < at_a));
                !passes || can_swap(self.b, y, other)
            });
            if fits_a && fits_b {
                moved.push((x, y));
            }
        }
        moved
    }

    /// Compares the paired items; the items between them only one copy has, except that a gap
    /// of one item on each side is one thing that differs.
    pub fn unify_aligned(&mut self, a: &[NodeIndex], b: &[NodeIndex], pairs: &[Pair]) {
        let moved = self.moved(a, b, pairs);
        self.shared.is_reordered |= moved
            .iter()
            .any(|&(x, y)| !(is_fixed(self.a, x) && is_fixed(self.b, y)));
        let (mut left_a, mut left_b) = (a, b);
        let ends = pairs.iter().map(|pair| (Some(pair.a), Some(pair.b)));
        for (to_a, to_b) in ends.chain(std::iter::once((None, None))) {
            let mut gap_a = take_until(&mut left_a, to_a);
            let mut gap_b = take_until(&mut left_b, to_b);
            for &(x, y) in &moved {
                let here = gap_a.contains(&x) || gap_b.contains(&y);
                gap_a.retain(|&item| item != x);
                gap_b.retain(|&item| item != y);
                // The first place where a copy has it comes before every use.
                if here && !self.is_compared(x) {
                    self.unify(x, y);
                }
            }
            self.unify_gap(&gap_a, &gap_b);
            if let (Some(x), Some(y)) = (to_a, to_b) {
                self.unify(x, y);
            }
        }
    }

    /// Compares what the copies have between two pairs.
    fn unify_gap(&mut self, a: &[NodeIndex], b: &[NodeIndex]) {
        let (names_a, rest_a) = split_names(self.a, a);
        let (names_b, rest_b) = split_names(self.b, b);
        // One statement on each side, with names for parts of it on one of them.
        let (alone_a, alone_b, named) = match (a, b, rest_a.as_slice(), rest_b.as_slice()) {
            (&[x], &[y], ..) => (x, y, false),
            (_, _, &[x], &[y]) => (x, y, true),
            _ => {
                self.lacks(a, &[]);
                self.lacks(&[], b);
                return;
            }
        };
        if named {
            self.lacks(&names_a, &names_b);
        }
        let kind = self.a.kind(alone_a);
        if kind == self.b.kind(alone_b) && (named || matches!(kind, CodeKind::Let | CodeKind::Arm))
        {
            self.unify(alone_a, alone_b);
        } else {
            self.whole(alone_a, alone_b);
        }
    }

    /// Takes down items that only one copy has. One that names a value may turn out to be no
    /// difference where the other copy has the value itself.
    fn lacks(&mut self, a: &[NodeIndex], b: &[NodeIndex]) {
        for &x in a {
            self.named_a
                .extend(name_of(self.a, x).map(|local| (local, x)));
            let hole = Hole::new(Difference::Extra, Some(x), None);
            self.shared.holes.push(hole);
        }
        for &y in b {
            self.named_b
                .extend(name_of(self.b, y).map(|local| (local, y)));
            let hole = Hole::new(Difference::Extra, None, Some(y));
            self.shared.holes.push(hole);
        }
    }

    /// The value behind the one use of a name that only this copy has. The `let` is no
    /// difference then.
    fn value_of(
        &mut self,
        tree: &Tree<'_>,
        at: NodeIndex,
        names: fn(&mut Self) -> &mut Names,
    ) -> Option<NodeIndex> {
        if tree.kind(at) != CodeKind::Local {
            return None;
        }
        let statement = names(self).remove(&tree.local(at)?)?;
        let is_a = std::ptr::eq(tree, self.a);
        self.shared.holes.retain(|hole| {
            let side = if is_a { hole.a } else { hole.b };
            hole.what != Difference::Extra || side != Some(statement)
        });
        tree.kids(statement).last().copied()
    }

    /// What the copies share, after the last comparison.
    pub fn finish(mut self) -> Shared<'a> {
        self.widen_locals();
        let mut holes = std::mem::take(&mut self.shared.holes);
        let (mut names_a, mut names_b) = (BTreeSet::new(), BTreeSet::new());
        for hole in &mut holes {
            let in_both = hole.a.is_some() && hole.b.is_some();
            let mut is_inner = false;
            for (tree, at, bound, named, names) in [
                (self.a, hole.a, &self.bound, &self.named_a, &mut names_a),
                (
                    self.b,
                    hole.b,
                    &self.bound_back,
                    &self.named_b,
                    &mut names_b,
                ),
            ] {
                let mut places: Vec<NodeIndex> = at.into_iter().collect();
                while let Some(place) = places.pop() {
                    for local in tree.uses(place) {
                        is_inner |= bound.contains_key(&local) && !tree.is_param(local);
                        // A name that only the code here uses is a part of it.
                        if let Some(&statement) = named.get(&local)
                            && in_both
                            && names.insert(statement)
                        {
                            places.push(statement);
                        }
                    }
                }
            }
            hole.is_inner = is_inner;
        }
        holes.retain(|hole| {
            hole.what != Difference::Extra
                || !(hole.a.is_some_and(|at| names_a.contains(&at))
                    || hole.b.is_some_and(|at| names_b.contains(&at)))
        });
        self.shared.holes = holes;
        self.shared
    }

    /// Where the copies use different locals of the shared code, the call or operation around
    /// them is what differs: `a.contains(b)` against `b.contains(a)`.
    fn widen_locals(&mut self) {
        let mut wide = BTreeSet::new();
        for hole in &self.shared.holes {
            if let (Difference::Local, Some(a), Some(b)) = (hole.what, hole.a, hole.b)
                && self.a.kind(a) == CodeKind::Local
            {
                wide.extend(self.operation_around(a, b));
            }
        }
        let mut end = 0;
        for (a, b) in wide {
            // It is in the one before.
            if a < end {
                continue;
            }
            end = self.a.end(a);
            let inside = |hole: &Hole| {
                hole.a.is_some_and(|at| self.a.within(a).contains(&at))
                    && hole.b.is_some_and(|at| self.b.within(b).contains(&at))
            };
            self.shared.holes.retain(|hole| !inside(hole));
            self.shared.size = self.shared.size.saturating_sub(self.a.size(a));
            self.shared.logic = self.shared.logic.saturating_sub(self.a.logic(a));
            // Two values of one name: no text could tell the caller which is meant.
            let what = if render(self.a, a) == render(self.b, b) {
                Difference::Local
            } else {
                Difference::Value
            };
            self.hole(what, a, b);
        }
    }

    fn operation_around(&self, a: NodeIndex, b: NodeIndex) -> Option<(NodeIndex, NodeIndex)> {
        self.a
            .ancestors(a)
            .zip(self.b.ancestors(b))
            .skip(1)
            .take_while(|&(x, y)| self.same_head(x, y))
            .find(|&(x, _)| matches!(self.a.kind(x), CodeKind::Call | CodeKind::Binary))
    }

    /// Whether the `let` was compared already.
    fn is_compared(&self, statement: NodeIndex) -> bool {
        self.a
            .binds(statement)
            .any(|local| self.bound.contains_key(&local))
    }

    /// Compares two whole functions.
    pub fn unify_functions(&mut self) {
        self.is_whole = true;
        // Parameters go together by type, in order.
        let params_b = self.b.params();
        let mut left = params_b.as_slice();
        for x in self.a.params() {
            let ty = self.a.ty(x);
            if let Some(at) = left.iter().position(|&y| self.b.ty(y) == ty) {
                if let Some(&y) = left.get(at) {
                    self.unify(x, y);
                }
                left = left.get(at + 1..).unwrap_or_default();
            }
        }
        if self.a.ty(ROOT) != self.b.ty(ROOT) {
            let types = (self.a.ty_text(ROOT), self.b.ty_text(ROOT));
            self.shared.types.insert(types);
        }
        self.unify(self.a.body(), self.b.body());
    }
}

/// Whether the braces around an operand are there for a lock guard or the like, which goes at their
/// end. The facts leave out other braces around one expression.
fn ends_temporary(tree: &Tree<'_>, at: NodeIndex) -> bool {
    tree.kind(at) == CodeKind::Block
        && tree
            .only_kid(at)
            .is_some_and(|only| tree.ty(only) == tree.ty(at))
}

/// Takes the items before `end` off the list, and `end` itself; all of them without an `end`.
fn take_until(list: &mut &[NodeIndex], end: Option<NodeIndex>) -> Vec<NodeIndex> {
    let mut parts = list.splitn(2, |&item| Some(item) == end);
    let before = parts.next().unwrap_or_default().to_vec();
    *list = parts.next().unwrap_or_default();
    before
}

/// The items that only name a value, and the others.
fn split_names(tree: &Tree<'_>, items: &[NodeIndex]) -> (Vec<NodeIndex>, Vec<NodeIndex>) {
    items
        .iter()
        .partition(|&&item| name_of(tree, item).is_some())
}

/// The local of `let x = value` that is used once, if the value could stand there.
fn name_of(tree: &Tree<'_>, statement: NodeIndex) -> Option<u32> {
    let kids = tree.kids(statement);
    let (CodeKind::Let, &[pattern, _]) = (tree.kind(statement), kids.as_slice()) else {
        return None;
    };
    let local = tree.local(tree.only_kid(pattern)?)?;
    let mut uses = tree
        .all()
        .filter(|&at| tree.kind(at) == CodeKind::Local && tree.local(at) == Some(local));
    let (Some(used_at), None) = (uses.next(), uses.next()) else {
        return None;
    };
    (tree.text(pattern).is_empty() && can_stand_at(tree, statement, used_at)).then_some(local)
}
