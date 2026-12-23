//! Calls whose input is a constant of the program: every run passes them the same values, so
//! they fail on every run or on none, and no input of the program decides which.

use rustc_hir::def::{CtorKind, DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::{BorrowKind, Expr, ExprKind, Mutability, StructTailExpr};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::{ExpnKind, MacroKind, sym};

use korsai::models::schema::ActiveModels;

use super::places::immutable_let_init;
use crate::paths;

/// How a constant value is computed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Constant {
    /// Also by functions that are not `const fn`, each of whose result depends only on its
    /// arguments: the value is the same on every run, but only a run computes it.
    Pure,
    /// Only by `const fn`s that stable Rust can call in a constant: the compiler can compute it.
    Const,
}

/// Functions outside `const fn` whose result depends only on their arguments: the parsing and
/// conversion traits and the constructors that check their input.
const PURE_CALLS: &[&str] = &[
    "core::str::parse",
    "core::str::FromStr::from_str",
    "core::convert::From::from",
    "core::convert::Into::into",
    "core::convert::TryFrom::try_from",
    "core::convert::TryInto::try_into",
    "alloc::string::ToString::to_string",
    "alloc::borrow::ToOwned::to_owned",
    "alloc::string::String::from_utf8",
    "alloc::ffi::CString::new",
];

/// Nested immutable locals followed to their `let` before giving up.
const MAX_DEPTH: usize = 8;

/// How the input of `call` to `callee`, a library function that panics on some input, is
/// computed: `None` when any of it can differ between runs. Only the value of an `unwrap` or
/// an `expect` counts, not its message.
pub fn input<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    call: &'tcx Expr<'tcx>,
    callee: DefId,
    receiver_only: bool,
    models: &ActiveModels,
) -> Option<Constant> {
    let inputs: Vec<&Expr<'_>> = match call.kind {
        ExprKind::MethodCall(_, receiver, args, _) => {
            std::iter::once(receiver).chain(args).collect()
        }
        ExprKind::Call(_, args) => args.iter().collect(),
        _ => return None,
    };
    let inputs = if receiver_only {
        &inputs[..inputs.len().min(1)]
    } else {
        &*inputs
    };
    // A constant that is itself an `Option` or a `Result` is absent on purpose in some build (a
    // binary that one build leaves out): unwrapping it reports that build, which a check at
    // compile time would refuse to build.
    if receiver_only
        && inputs
            .first()
            .is_some_and(|value| named_constant(typeck, value))
    {
        return None;
    }
    let own = if tcx.is_stable_const_fn(callee) {
        Constant::Const
    } else {
        Constant::Pure
    };
    let visitor = Values {
        tcx,
        typeck,
        models,
    };
    inputs.iter().try_fold(own, |level, input| {
        Some(level.min(visitor.value(input, 0)?))
    })
}

/// A path to a `const` item or an associated constant.
fn named_constant(typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    match expr.kind {
        ExprKind::DropTemps(inner) => named_constant(typeck, inner),
        ExprKind::Path(ref qpath) => matches!(
            typeck.qpath_res(qpath, expr.hir_id),
            Res::Def(DefKind::Const | DefKind::AssocConst, _)
        ),
        _ => false,
    }
}

struct Values<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'a TypeckResults<'tcx>,
    models: &'a ActiveModels,
}

impl<'tcx> Values<'_, 'tcx> {
    fn value(&self, expr: &'tcx Expr<'tcx>, depth: usize) -> Option<Constant> {
        if depth > MAX_DEPTH || self.typeck.hir_owner != expr.hir_id.owner {
            return None;
        }
        let all = |exprs: &'tcx [Expr<'tcx>]| {
            exprs.iter().try_fold(Constant::Const, |level, expr| {
                Some(level.min(self.value(expr, depth + 1)?))
            })
        };
        let builtin = !self.typeck.is_method_call(expr);
        match expr.kind {
            ExprKind::Lit(_) | ExprKind::ConstBlock(_) => Some(Constant::Const),
            ExprKind::DropTemps(inner)
            | ExprKind::AddrOf(BorrowKind::Ref, Mutability::Not, inner)
            | ExprKind::Cast(inner, _)
            | ExprKind::Field(inner, _)
            | ExprKind::Repeat(inner, _) => self.value(inner, depth + 1),
            ExprKind::Unary(_, inner) if builtin => self.value(inner, depth + 1),
            ExprKind::Binary(_, left, right) | ExprKind::Index(left, right, _) if builtin => Some(
                self.value(left, depth + 1)?
                    .min(self.value(right, depth + 1)?),
            ),
            ExprKind::Tup(items) | ExprKind::Array(items) => all(items),
            ExprKind::Struct(_, fields, tail) => {
                let tail = match tail {
                    StructTailExpr::None => Constant::Const,
                    StructTailExpr::Base(base) => self.value(base, depth + 1)?,
                    _ => return None,
                };
                fields.iter().try_fold(tail, |level, field| {
                    Some(level.min(self.value(field.expr, depth + 1)?))
                })
            }
            ExprKind::Block(block, None) if block.stmts.is_empty() => {
                self.value(block.expr?, depth + 1)
            }
            ExprKind::Path(ref qpath) => match self.typeck.qpath_res(qpath, expr.hir_id) {
                Res::Def(
                    DefKind::Const
                    | DefKind::AssocConst
                    | DefKind::ConstParam
                    | DefKind::Ctor(_, CtorKind::Const),
                    _,
                ) => Some(Constant::Const),
                Res::Local(local) => self.local(local, depth),
                _ => None,
            },
            ExprKind::Call(callee, args) => {
                let ExprKind::Path(ref qpath) = callee.kind else {
                    return None;
                };
                let own = match self.typeck.qpath_res(qpath, callee.hir_id) {
                    Res::Def(DefKind::Ctor(_, CtorKind::Fn), _) => Constant::Const,
                    Res::Def(DefKind::Fn | DefKind::AssocFn, def_id) => self.call(def_id, expr)?,
                    _ => return None,
                };
                Some(own.min(all(args)?))
            }
            ExprKind::MethodCall(_, receiver, args, _) => {
                let def_id = self.typeck.type_dependent_def_id(expr.hir_id)?;
                let own = self
                    .call(def_id, expr)?
                    .min(self.value(receiver, depth + 1)?);
                Some(own.min(all(args)?))
            }
            _ => None,
        }
    }

    /// An immutable local holds the value of its `let` when nothing can change it through a
    /// shared reference either.
    fn local(&self, local: rustc_hir::HirId, depth: usize) -> Option<Constant> {
        let init = immutable_let_init(self.tcx, local)?;
        let env = ty::TypingEnv::non_body_analysis(self.tcx, self.typeck.hir_owner.def_id);
        if !self
            .typeck
            .node_type_opt(local)
            .is_some_and(|ty| ty.is_freeze(self.tcx, env))
        {
            return None;
        }
        self.value(init, depth + 1)
    }

    /// How a call of `def_id` computes its result from its arguments.
    fn call(&self, def_id: DefId, call: &Expr<'_>) -> Option<Constant> {
        if self.tcx.is_stable_const_fn(def_id) {
            return Some(Constant::Const);
        }
        let pure = paths::matches(self.tcx, def_id, PURE_CALLS)
            || paths::lookup_call(
                self.tcx,
                Some(self.typeck),
                def_id,
                call,
                &self.models.panics.pure,
            )
            .is_some()
            || self.in_vec_macro(call);
        pure.then_some(Constant::Pure)
    }

    /// A call that `vec!` writes around the items the caller passes to it.
    fn in_vec_macro(&self, call: &Expr<'_>) -> bool {
        let expn = call.span.ctxt().outer_expn_data();
        matches!(expn.kind, ExpnKind::Macro(MacroKind::Bang, name) if name == sym::vec)
            && expn
                .macro_def_id
                .is_some_and(|def_id| paths::is_std_crate(self.tcx, def_id.krate))
    }
}
