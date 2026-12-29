//! Functions that move the work they are given off the async executor, as
//! `fn run_on_thread(work: impl FnOnce() + Send + 'static) { thread::spawn(work); }` does, and
//! the code that others hand to such functions. Which functions do is only known for the whole
//! workspace, as one can hand its work on to a function of another crate.

use std::collections::{BTreeSet, HashMap, HashSet};

use rustc_hir::def::{DefKind, Res};
use rustc_hir::{Expr, ExprKind, HirId, PatKind, QPath, Stmt, StmtKind};
use rustc_middle::ty::{self, Ty};
use rustc_span::Span;

use korsai::wire::{CanonicalKey, CrateFacts, RawHandedCode, RawOffloadParam};

use crate::blocking;
use crate::walk::{Call, Collector, Cx, FnOwner, Function};

type Param = (CanonicalKey, u32);

/// A parameter that can hold work, and what its function does with it.
struct Work {
    param: Param,
    /// Whether every use so far hands it on.
    handed_on: bool,
    used: bool,
    /// The parameters of workspace functions it goes to, beside the known offloads.
    to: BTreeSet<Param>,
}

#[derive(Default)]
pub struct Offloads {
    works: Vec<Work>,
    /// The bindings that hold a parameter of `works`: its own, and those it moves to.
    bindings: HashMap<HirId, usize>,
    /// Closures and parameters that are arguments of a workspace function.
    arguments: HashMap<HirId, Param>,
    /// Initializers that only move a parameter to another binding.
    moves: HashSet<HirId>,
    handed: Vec<RawHandedCode>,
}

impl<'tcx> Collector<'tcx> for Offloads {
    fn function(&mut self, cx: &mut Cx<'_, 'tcx>, function: &Function<'_, 'tcx>) {
        // An implementation can replace the body that a trait provides.
        if function.owner == FnOwner::Trait {
            return;
        }
        let Some(key) = function.key else {
            return;
        };
        let signature = cx.tcx.fn_sig(function.def_id).instantiate_identity();
        let inputs = signature.skip_normalization().skip_binder().inputs();
        for ((index, param), &ty) in (0..).zip(function.body.params).zip(inputs) {
            if let PatKind::Binding(_, binding, _, None) = param.pat.kind
                && can_hold_work(ty)
            {
                self.bindings.insert(binding, self.works.len());
                self.works.push(Work {
                    param: (key.clone(), index),
                    handed_on: true,
                    used: false,
                    to: BTreeSet::new(),
                });
            }
        }
    }

    /// `let work = work;`, which is also how the body of an `async fn` takes its parameters.
    fn stmt(&mut self, _cx: &mut Cx<'_, 'tcx>, stmt: &'tcx Stmt<'tcx>) {
        if let StmtKind::Let(local) = stmt.kind
            && let PatKind::Binding(_, binding, _, None) = local.pat.kind
            && let Some(init) = local.init
            && let Some(&work) = local_of(init).and_then(|from| self.bindings.get(&from))
        {
            self.bindings.insert(binding, work);
            self.moves.insert(init.hir_id);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        // The walk does not come to the callee of `work()`.
        let named = match expr.kind {
            ExprKind::Call(callee, _) => callee,
            _ => expr,
        };
        let Some(&work) = local_of(named).and_then(|local| self.bindings.get(&local)) else {
            return;
        };
        if self.moves.contains(&expr.hir_id) {
            return;
        }
        let argument = self.enclosing_argument(cx, expr.hir_id);
        let Some(work) = self.works.get_mut(work) else {
            return;
        };
        work.used = true;
        if cx.scope.in_offload() {
            return;
        }
        match argument {
            Some(param) => {
                work.to.insert(param);
            }
            None => work.handed_on = false,
        }
    }

    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        if cx.scope.in_offload()
            || cx.scope.is_test()
            || cx.sites.written_by_another_package(call.span)
            || blocking::is_blocking_offload(cx.tcx, call.def_id, cx.models)
        {
            return;
        }
        let Some(callee) = cx.keys.key_for_def(call.def_id) else {
            return;
        };
        for (index, arg) in (u32::from(call.receiver.is_some())..).zip(call.args) {
            let arg = unboxed(cx, arg);
            let is_code = match arg.kind {
                ExprKind::Closure(_) => true,
                ExprKind::Path(QPath::Resolved(_, path)) => {
                    matches!(path.res, Res::Def(DefKind::Fn | DefKind::AssocFn, _))
                }
                _ => false,
            };
            if is_code {
                self.hand(cx, arg.span, &callee, index);
            }
            if is_code || local_of(arg).is_some_and(|local| self.bindings.contains_key(&local)) {
                self.arguments.insert(arg.hir_id, (callee.clone(), index));
            }
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.offload_params = self
            .works
            .into_iter()
            .filter(|work| work.used && work.handed_on)
            .map(|work| RawOffloadParam {
                function: work.param.0,
                index: work.param.1,
                to: work.to.into_iter().collect(),
            })
            .collect();
        facts.handed_code = self.handed;
    }
}

impl Offloads {
    fn hand(&mut self, cx: &mut Cx<'_, '_>, span: Span, callee: &CanonicalKey, index: u32) {
        if let Some(site) = cx.position(span) {
            self.handed.push(RawHandedCode {
                file: site.file,
                start: (site.line, site.column),
                end: site.end,
                callee: callee.clone(),
                index,
            });
        }
    }

    /// The parameter that `id`, or the innermost closure around it, is an argument for.
    fn enclosing_argument(&self, cx: &Cx<'_, '_>, id: HirId) -> Option<Param> {
        std::iter::once(id)
            .chain(cx.tcx.hir_parent_id_iter(id))
            .take_while(|at| at.owner == id.owner)
            .find_map(|at| self.arguments.get(&at))
            .cloned()
    }
}

/// `work` of `Box::new(work)` and `Box::pin(work)`.
fn unboxed<'tcx>(cx: &Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    if let ExprKind::Call(callee, [inner]) = expr.kind
        && let ExprKind::Path(qpath) = &callee.kind
        && let Some(typeck) = cx.scope.typeck_of(callee.hir_id)
        && let Some(def_id) = typeck.qpath_res(qpath, callee.hir_id).opt_def_id()
        && matches!(cx.tcx.item_name(def_id).as_str(), "new" | "pin")
        && typeck
            .expr_ty(expr)
            .peel_refs()
            .walk()
            .any(|part| part.as_type().is_some_and(Ty::is_box))
    {
        return inner;
    }
    expr
}

fn local_of(expr: &Expr<'_>) -> Option<HirId> {
    match expr.kind {
        ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
            Res::Local(local) => Some(local),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a value of type `ty` can be a closure or a future: a type parameter (`impl FnOnce()`
/// too), a function pointer, or a box.
fn can_hold_work(ty: Ty<'_>) -> bool {
    matches!(ty.kind(), ty::Param(_) | ty::FnPtr(..))
        || ty.is_box()
        || matches!(ty.kind(), ty::Adt(adt, args) if adt.is_pin() && args.types().any(Ty::is_box))
}
