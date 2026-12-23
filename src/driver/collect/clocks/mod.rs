mod analyze;
mod env_gate;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use rustc_hir::def::Res;
use rustc_hir::{Expr, ExprKind, HirId, QPath};

use korsai::models::schema::ActiveModels;
use korsai::wire::{
    CanonicalKey, ClockContextKind, CrateFacts, RawClock, RawClockContext, RawDispatch,
    RawEnvGateCall,
};

use self::analyze::Clock;
use self::env_gate::EnvGate;
use crate::hir_util;
use crate::walk::scan::{self, CrateScan};
use crate::walk::sites::Site;
use crate::walk::{Call, Collector, Cx, FnOwner, Function};

/// A call that keeps or reads time in a test unit, before whole-program analysis resolves
/// paused clocks and skipped tests across the workspace call graph.
struct Timed {
    call: String,
    clock: Clock,
    site: Site,
    module: Vec<String>,
    holder: Option<CanonicalKey>,
    in_test: bool,
}

/// Collects test-side clock calls (in test units) and per-function clock contexts
/// (`Paused`, `SkippedTest`, `RealIo`, `WallClock`) across all units.
pub struct Clocks<'a> {
    scan: &'a CrateScan,
    test_unit: bool,
    /// Crate names whose clocks can be paused/faked (derived from `ActiveModels`).
    fakeable_crates: BTreeSet<String>,
    timed: Vec<Timed>,
    /// A pause outside any item covers only clocks outside any item.
    paused_loose: bool,
    /// Per-function context facts, keyed by `(holder, kind)` with the smallest call name.
    contexts: BTreeMap<(CanonicalKey, ClockContextKind), String>,
    /// `(test, helper)` pairs where `test` returns early on a workspace helper call.
    env_gate_calls: BTreeSet<(CanonicalKey, CanonicalKey)>,
    /// Holders that assert on an elapsed-time measurement outside a bounded poll loop.
    measured: BTreeSet<Option<CanonicalKey>>,
    /// Locals holding an elapsed-time measurement, until an assertion reads them.
    measured_locals: HashSet<HirId>,
    /// Resolved workspace trait dispatches in test units, so `time-in-test` propagates
    /// paused/skipped/real-I/O context into trait-impl test helpers.
    dispatches: Vec<RawDispatch>,
}

impl<'a> Clocks<'a> {
    pub fn new(scan: &'a CrateScan, models: &ActiveModels, test_unit: bool) -> Self {
        let fakeable_crates = models
            .time_in_test
            .fake
            .iter()
            .chain(&models.time_in_test.paused_test_macros)
            .filter_map(|pat| pat.split("::").next())
            .map(str::to_owned)
            .collect();
        Clocks {
            scan,
            test_unit,
            fakeable_crates,
            timed: Vec::new(),
            paused_loose: false,
            contexts: BTreeMap::new(),
            env_gate_calls: BTreeSet::new(),
            measured: BTreeSet::new(),
            measured_locals: HashSet::new(),
            dispatches: Vec::new(),
        }
    }

    fn is_fakeable_clock(&self, call: &str) -> bool {
        call.split("::")
            .next()
            .is_some_and(|krate| self.fakeable_crates.contains(krate))
    }

    fn record_context(&mut self, holder: CanonicalKey, kind: ClockContextKind, call: String) {
        match self.contexts.entry((holder, kind)) {
            Entry::Occupied(mut entry) => {
                if call < *entry.get() {
                    *entry.get_mut() = call;
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(call);
            }
        }
    }

    fn record_pause(&mut self, holder: Option<CanonicalKey>) {
        match holder {
            Some(holder) => {
                self.record_context(holder, ClockContextKind::Paused, String::new());
            }
            None => self.paused_loose = true,
        }
    }

    fn record_dispatch<'tcx>(&mut self, cx: &Cx<'_, 'tcx>, call: &Call<'tcx>) {
        let Some(holder) = cx.scope.holder() else {
            return;
        };
        let args_at = match call.expr.kind {
            ExprKind::Call(callee, _) => callee.hir_id,
            _ => call.expr.hir_id,
        };
        if let Some(args_typeck) = cx.scope.typeck_of(args_at)
            && let Some(callee) =
                hir_util::resolve_workspace_impl(cx.tcx, cx.keys, args_typeck, call.def_id, args_at)
            && let Some(callee) = cx.keys.key_for_def(callee)
        {
            self.dispatches.push(RawDispatch { holder, callee });
        }
    }
}

impl<'tcx> Collector<'tcx> for Clocks<'_> {
    fn function(&mut self, cx: &mut Cx<'_, 'tcx>, function: &Function<'_, 'tcx>) {
        let Some(key) = function.key else {
            return;
        };
        let is_test =
            function.owner == FnOwner::Free && scan::is_test_fn(cx.tcx, self.scan, function.def_id);
        if !is_test
            && cx.tcx.has_typeck_results(function.def_id)
            && let Some(kind) = env_gate::env_gate_helper(
                cx.tcx,
                cx.tcx.typeck(function.def_id),
                function.def_id,
                function.body,
            )
        {
            self.record_context(key.clone(), kind, String::new());
        }
        if !self.test_unit {
            return;
        }
        if function.owner == FnOwner::Free {
            if analyze::starts_paused_attr(
                cx.tcx
                    .hir_attrs(cx.tcx.local_def_id_to_hir_id(function.def_id)),
            ) || scan::has_paused_test_macro(
                cx.tcx,
                function.def_id,
                function.body.value.span,
                cx.models,
            ) {
                self.record_context(key.clone(), ClockContextKind::Paused, String::new());
            }
            if self.scan.ignored_test_fns.contains(&function.def_id) {
                self.record_context(key.clone(), ClockContextKind::SkippedTest, String::new());
                return;
            }
        }
        if cx.tcx.has_typeck_results(function.def_id) {
            let typeck = cx.tcx.typeck(function.def_id);
            match env_gate::env_gate(cx.tcx, cx.keys, typeck, function.body) {
                EnvGate::Direct => {
                    self.record_context(key.clone(), ClockContextKind::SkippedTest, String::new());
                }
                EnvGate::Helpers(helpers) => {
                    for helper in helpers {
                        self.env_gate_calls.insert((key.clone(), helper));
                    }
                }
            }
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        if !self.test_unit {
            return;
        }
        if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
            && let Res::Local(binding) = path.res
            && self.measured_locals.contains(&binding)
            && analyze::in_assertion(cx.tcx, expr.hir_id)
            && !cx.scope.typeck_of(expr.hir_id).is_some_and(|typeck| {
                analyze::in_bounded_poll_loop(cx.tcx, typeck, expr.hir_id, cx.models)
            })
        {
            self.measured.insert(cx.scope.holder());
        }
    }

    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        let typeck = cx.scope.typeck_of(call.expr.hir_id);
        let is_real_io = if let Some(io) =
            analyze::real_io_call(cx.tcx, typeck, call.def_id, call.expr, cx.models)
        {
            if let Some(holder) = cx.scope.holder() {
                self.record_context(holder, ClockContextKind::RealIo, io);
            }
            true
        } else {
            false
        };
        let time_call = if is_real_io {
            None
        } else {
            let found = analyze::keeping_time(cx.tcx, typeck, call.def_id, call.expr, cx.models);
            if let Some((ref name, Clock::Now)) = found
                && !self.is_fakeable_clock(name)
                && let Some(holder) = cx.scope.holder()
            {
                self.record_context(holder, ClockContextKind::WallClock, name.clone());
            }
            found
        };
        if !self.test_unit {
            return;
        }
        self.record_dispatch(cx, call);
        if analyze::is_tokio_start_paused_true(cx.tcx, call.def_id, call.args) {
            self.record_pause(cx.scope.holder());
            return;
        }
        if analyze::is_measurement(cx.tcx, call.def_id, call.args, cx.models) {
            if typeck.is_some_and(|typeck| {
                analyze::in_bounded_poll_loop(cx.tcx, typeck, call.expr.hir_id, cx.models)
            }) {
                return;
            }
            if analyze::in_assertion(cx.tcx, call.expr.hir_id) {
                self.measured.insert(cx.scope.holder());
            } else if let Some(binding) = analyze::measured_binding(cx.tcx, call.expr.hir_id) {
                self.measured_locals.insert(binding);
            }
            return;
        }
        let Some((name, clock)) = time_call.or_else(|| {
            is_real_io
                .then(|| analyze::keeping_time(cx.tcx, typeck, call.def_id, call.expr, cx.models))
                .flatten()
        }) else {
            return;
        };
        if clock == Clock::Fake {
            self.record_pause(cx.scope.holder());
            return;
        }
        if cx.sites.written_by_another_package(call.span) || analyze::waits_zero(call.args) {
            return;
        }
        if clock == Clock::Sleep
            && typeck.is_some_and(|typeck| {
                analyze::in_bounded_poll_loop(cx.tcx, typeck, call.expr.hir_id, cx.models)
            })
        {
            return;
        }
        // From the callee to the closing parenthesis.
        let Some(site) = cx.position(call.span.to(call.expr.span)) else {
            return;
        };
        self.timed.push(Timed {
            call: name,
            clock,
            site,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            in_test: cx.scope.is_test(),
        });
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        let Clocks {
            fakeable_crates,
            timed,
            paused_loose,
            contexts,
            env_gate_calls,
            measured,
            dispatches,
            ..
        } = *self;
        facts.dispatches.extend(dispatches);
        facts.clock_contexts = contexts
            .into_iter()
            .map(|((holder, kind), call)| RawClockContext { holder, kind, call })
            .collect();
        facts.env_gate_calls = env_gate_calls
            .into_iter()
            .map(|(test, helper)| RawEnvGateCall { test, helper })
            .collect();
        if timed.is_empty() {
            return;
        }
        let mut clocks = Vec::new();
        for timed in timed {
            // A pause outside any item covers loose fakeable clocks in this unit.
            let on_loose_paused_clock = timed.holder.is_none()
                && paused_loose
                && timed
                    .call
                    .split("::")
                    .next()
                    .is_some_and(|krate| fakeable_crates.contains(krate));
            // Sleeping synchronizes on real time; a timestamp only matters when a test
            // asserts on a measurement (`assert!(start.elapsed() < ..)`).
            let flaky = match timed.clock {
                Clock::Sleep => true,
                Clock::Now => measured.contains(&timed.holder),
                Clock::Fake => false,
            };
            if flaky && !on_loose_paused_clock {
                clocks.push(RawClock {
                    file: timed.site.file,
                    line: timed.site.line,
                    column: timed.site.column,
                    end: timed.site.end,
                    module: timed.module,
                    holder: timed.holder,
                    call: timed.call,
                    in_test: timed.in_test,
                    is_now: timed.clock == Clock::Now,
                });
            }
        }
        facts.clocks = clocks;
    }
}
