//! The code of a function as a tree of nodes, for the rules that compare functions
//! (`duplicate-body`, `repeated-logic`).

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{CanonicalKey, CodeFlags};

/// What a node of a code tree is. The label's text says which one: the definition a call
/// resolves to, the operator, the value of a literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CodeKind {
    /// Not a node: the text of a type, for [`CodeNode::ty`].
    Type,
    /// Not a node: something the function is under, such as a `cfg` or a trait.
    Context,
    /// The function: its parameter patterns, then its body. The text says which lifetimes of the
    /// signature are the same or `'static`; its types do not.
    Function,
    /// A use of a local.
    Local,
    /// The place a pattern binds a local at; the text is its name, which does not count when
    /// trees are compared.
    Binding,
    Literal,
    /// A path to a constant or a static.
    Constant,
    /// A path to a function that is not called there.
    FunctionPath,
    /// A constructor, called or not, or a struct literal, by its variant or struct.
    Build,
    /// A field of a struct literal.
    FieldInit,
    /// A call of a function or method, with the receiver as the first argument.
    Call,
    /// A call of a value: the callee, then the arguments.
    CallValue,
    /// A type written at a call or path, such as a turbofish.
    TypeArgument,
    Field,
    Index,
    Unary,
    Binary,
    Assign,
    AssignOp,
    Borrow,
    Cast,
    If,
    Match,
    Arm,
    /// `let PATTERN = value` as a condition.
    LetCondition,
    Loop,
    While,
    For,
    Break,
    Continue,
    Return,
    /// `value?`
    Try,
    Await,
    Closure,
    Block,
    Unsafe,
    Let,
    /// `let PATTERN = value else { .. }`
    LetElse,
    /// A tuple, an array or `[value; n]`.
    Sequence,
    /// A call of a macro: the code its caller wrote in it.
    Macro,
    /// An item inside a body.
    Item,
    Other,
    Pattern,
}

/// The text of a [`CodeKind::Borrow`] that nobody wrote: a method takes its receiver by `&mut`.
pub const SILENT_BORROW: &str = "&mut~";
/// The text of a [`CodeKind::Let`] whose value makes something on the way that does more than
/// free memory when it is dropped, such as a lock guard.
pub const DROPS_TEMPORARY: &str = "temporary";
/// The text of a [`CodeKind::Let`] whose value itself is such a thing.
pub const DROPS_VALUE: &str = "drops";

/// A label that nodes point at, once per crate.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RawCodeLabel(pub CodeKind, pub String);

/// One node of a tree; a tree is written with each node before its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeNode {
    /// The index of its label.
    pub label: u32,
    /// The index of the label of its type; 0 when it has none.
    pub ty: u32,
    /// How many nodes are below it, or the number of the local for
    /// [`CodeKind::Local`] and [`CodeKind::Binding`].
    pub below: u32,
    /// The line it starts on.
    pub line: u32,
}

/// Where a statement of a block is: its node, its first column, and the line and column after
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementAt(pub u32, pub u32, pub u32, pub u32);

/// The code of a production function.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawCode {
    pub item: CanonicalKey,
    pub flags: CodeFlags,
    /// The label that calls of this function carry.
    pub token: u32,
    /// Labels of what the function is under: `cfg` predicates and the trait it implements.
    pub context: Vec<u32>,
    pub nodes: PackedNodes,
    /// The statements of blocks, by node.
    pub statements: Vec<StatementAt>,
}

/// The nodes of a tree. In the facts file they are one string, in which each number takes
/// five bits a character: a crate has hundreds of thousands of nodes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackedNodes(pub Vec<CodeNode>);

const DIGITS: &[u8; 64] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-_";
const MORE: u32 = 32;

fn pack(out: &mut String, mut number: u32) {
    loop {
        let low = number % MORE;
        number /= MORE;
        let digit = if number == 0 { low } else { low + MORE };
        out.push(DIGITS.get(digit as usize).copied().map_or('_', char::from));
        if number == 0 {
            return;
        }
    }
}

/// The step from one line to the next, small either way: `2n` forwards, `2n + 1` back.
fn step(from: u32, to: u32) -> u32 {
    if to >= from {
        (to - from).wrapping_mul(2)
    } else {
        (from - to).wrapping_mul(2).wrapping_add(1)
    }
}

fn unstep(from: u32, step: u32) -> u32 {
    if step.is_multiple_of(2) {
        from.wrapping_add(step / 2)
    } else {
        from.wrapping_sub(step / 2)
    }
}

fn unpack(digits: &mut impl Iterator<Item = u8>) -> Option<u32> {
    let mut number = 0_u32;
    let mut shift = 0;
    loop {
        let digit = match digits.next()? {
            byte @ b'0'..=b'9' => byte - b'0',
            byte @ b'a'..=b'z' => byte - b'a' + 10,
            byte @ b'A'..=b'Z' => byte - b'A' + 36,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        let digit = u32::from(digit);
        number |= (digit % MORE).checked_shl(shift)?;
        if digit < MORE {
            return Some(number);
        }
        shift += 5;
    }
}

impl Serialize for PackedNodes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(self.0.len() * 7);
        let mut at = 0;
        for node in &self.0 {
            pack(&mut out, node.label);
            pack(&mut out, node.ty);
            pack(&mut out, node.below);
            pack(&mut out, step(at, node.line));
            at = node.line;
        }
        serializer.serialize_str(&out)
    }
}

impl<'de> Deserialize<'de> for PackedNodes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let mut digits = text.bytes().peekable();
        let mut nodes = Vec::with_capacity(text.len() / 7);
        let mut at = 0;
        while digits.peek().is_some() {
            let mut next =
                || unpack(&mut digits).ok_or_else(|| D::Error::custom("a cut code tree"));
            let node = CodeNode {
                label: next()?,
                ty: next()?,
                below: next()?,
                line: unstep(at, next()?),
            };
            at = node.line;
            nodes.push(node);
        }
        Ok(Self(nodes))
    }
}

#[cfg(test)]
mod tests {
    use super::{CodeNode, PackedNodes};

    #[test]
    fn packed_nodes_read_back() {
        let node = |label, ty, below, line| CodeNode {
            label,
            ty,
            below,
            line,
        };
        let nodes = PackedNodes(vec![
            node(0, 0, 3, 0),
            node(31, 32, 1, 1024),
            node(1023, 1024, 0, 7),
            node(u32::MAX, u32::MAX, 0, 8),
        ]);
        let text = serde_json::to_string(&nodes).unwrap();
        assert_eq!(serde_json::from_str::<PackedNodes>(&text).unwrap(), nodes);
        for cut in ["\"00\"", "\"*\""] {
            serde_json::from_str::<PackedNodes>(cut).unwrap_err();
        }
    }
}
