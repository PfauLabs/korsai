use std::collections::BTreeMap;

use crate::facts::{BoolArg, BoolArgVia, ItemId, Program, TupleIndex};
use crate::lints::report::{
    HELD_IN_MIND, handwritten, item_display, item_location, legit, listed, push_overflow,
};
use crate::lints::{Diagnostic, Lint};

/// `bool` parameters of workspace functions that production calls fill with a value written in
/// the code, where the function's name does not say what the value means.
pub fn bool_literal_arguments(program: &Program) -> Vec<Diagnostic> {
    let mut by_param: BTreeMap<(ItemId, u32), Vec<&BoolArg>> = BTreeMap::new();
    for arg in &program.bool_args {
        if program.file(arg.file).is_none_or(|file| file.generated) {
            continue;
        }
        by_param
            .entry((arg.callee, arg.param_index))
            .or_default()
            .push(arg);
    }
    by_param
        .into_values()
        .filter_map(|args| report_bool_args(program, args))
        .collect()
}

fn report_bool_args(program: &Program, mut args: Vec<&BoolArg>) -> Option<Diagnostic> {
    let first = args.first()?;
    let callee = first.callee;
    if !handwritten(program, program.item(callee)?) {
        return None;
    }
    let location = item_location(program, callee)?;
    let name = item_display(program, callee)?;
    let param = first.param_name.as_str();
    args.sort_by(|a, b| {
        let at = |arg: &BoolArg| {
            (
                program.file(arg.file).map(|file| file.path.as_str()),
                arg.line,
                arg.column,
            )
        };
        at(a).cmp(&at(b))
    });
    let mut codes: Vec<String> = args.iter().map(|arg| format!("`{}`", arg.code)).collect();
    codes.sort();
    codes.dedup();
    let mut evidence: Vec<String> = args
        .iter()
        .take(HELD_IN_MIND)
        .filter_map(|arg| {
            let what = match arg.via {
                BoolArgVia::Literal => "",
                BoolArgVia::Local => ", a local bound to a literal",
                BoolArgVia::Const => ", a constant set to a literal",
            };
            Some(format!(
                "{}:{}:{}: passes `{}`{what}",
                program.file(arg.file)?.path,
                arg.line,
                arg.column,
                arg.code
            ))
        })
        .collect();
    push_overflow(&mut evidence, args.len(), "more call");
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::BoolLiteralArgument,
        key: format!("{name}({param})"),
        message: format!(
            "calls of `{name}` pass {} for the `bool` parameter `{param}`, which the call does not name",
            listed(&codes)
        ),
        location: Some(location),
        evidence,
        fix: format!(
            "replace `{param}: bool` of `{name}` with an enum whose variants name both cases, or split `{name}` into two functions named after them"
        ),
        legit_if: legit(
            Lint::BoolLiteralArgument,
            &format!("the code around every call already says what `{param}` means"),
        ),
    })
}

/// Workspace functions that return a tuple whose fields production calls read by position.
pub fn tuple_returns_indexed(program: &Program) -> Vec<Diagnostic> {
    let mut by_callee: BTreeMap<ItemId, Vec<&TupleIndex>> = BTreeMap::new();
    for read in &program.tuple_indexes {
        if program.file(read.file).is_none_or(|file| file.generated) {
            continue;
        }
        by_callee.entry(read.callee).or_default().push(read);
    }
    by_callee
        .into_values()
        .filter_map(|reads| report_tuple_indexes(program, reads))
        .collect()
}

fn report_tuple_indexes(program: &Program, mut reads: Vec<&TupleIndex>) -> Option<Diagnostic> {
    let callee = reads.first()?.callee;
    if !handwritten(program, program.item(callee)?) {
        return None;
    }
    let location = item_location(program, callee)?;
    let name = item_display(program, callee)?;
    reads.sort_by(|a, b| {
        let at = |read: &TupleIndex| {
            (
                program.file(read.file).map(|file| file.path.as_str()),
                read.line,
                read.column,
            )
        };
        at(a).cmp(&at(b))
    });
    let mut indexes: Vec<u32> = reads.iter().map(|read| read.index).collect();
    indexes.sort_unstable();
    indexes.dedup();
    let fields: Vec<String> = indexes.iter().map(|index| format!("`.{index}`")).collect();
    let mut evidence: Vec<String> = reads
        .iter()
        .take(HELD_IN_MIND)
        .filter_map(|read| {
            Some(format!(
                "{}:{}:{}: reads `.{}`",
                program.file(read.file)?.path,
                read.line,
                read.column,
                read.index
            ))
        })
        .collect();
    push_overflow(&mut evidence, reads.len(), "more read");
    let message = format!(
        "calls of `{name}` read {} of the returned tuple by position",
        listed(&fields)
    );
    let fix = format!("return a struct from `{name}` whose fields name the parts of the tuple");
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::TupleReturnIndexed,
        key: name,
        message,
        location: Some(location),
        evidence,
        fix,
        legit_if: legit(
            Lint::TupleReturnIndexed,
            "the tuple is a pair by nature, such as a key and its value, whose positions need no names",
        ),
    })
}
