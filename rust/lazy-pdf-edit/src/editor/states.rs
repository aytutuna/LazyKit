//! The graphics state in force before each operation of a content stream, as far as an edit needs it: the font
//! operator, how many `q` are open, whether a text object is open and the matrix.

use std::sync::Arc;

use lazy_pdf_fonts::{ContentOperation, Matrix};
use lazy_pdf_syntax::Object;

const MAX_STACK: usize = 256;

const TOP_LEVEL_SETTERS: [&str; 17] = [
    "cm", "gs", "Tc", "Tw", "\"", "Tz", "Tr", "Ts", "d", "J", "j", "w", "M", "i", "ri", "W", "W*",
];

/// What is in force before one operation. Instances are never changed after the scan.
#[derive(Debug, Clone)]
pub struct OpState {
    pub font: Option<Arc<ContentOperation>>,
    pub ctm: Matrix,
    /// Open `q` count, those past the interpreter's stack included.
    pub depth: usize,
    pub in_text: bool,
    /// An ExtGState was set.
    pub has_gs: bool,
}

impl OpState {
    fn new() -> OpState {
        OpState {
            font: None,
            ctm: Matrix::IDENTITY,
            depth: 0,
            in_text: false,
            has_gs: false,
        }
    }
}

/// The scan of a content stream: the state before each operation, and after the last.
pub struct OpStates {
    before: Vec<OpState>,
    pub end: OpState,
    /// The matrix in force once every open `q` has been closed.
    pub base_ctm: Matrix,
    /// A `Q` with nothing to pop: a `q` written ahead of the stream would be popped by it.
    pub stray: bool,
    /// An operator outside every `q` sets state that outlives the stream (8.4.2).
    pub sets_top_level: bool,
}

impl OpStates {
    /// The state before operation `index`; the end state for an index past the last.
    pub fn at(&self, index: usize) -> &OpState {
        self.before.get(index).unwrap_or(&self.end)
    }

    /// Follows the stack the way the interpreter does: a `Q` with nothing to pop is ignored.
    pub fn scan(ops: &[ContentOperation]) -> OpStates {
        let mut before = Vec::with_capacity(ops.len());
        let mut current = OpState::new();
        let mut stack: Vec<OpState> = Vec::new();
        let mut overflow = 0usize;
        let (mut stray, mut sets_top_level) = (false, false);
        for op in ops {
            before.push(current.clone());
            if stack.is_empty()
                && overflow == 0
                && TOP_LEVEL_SETTERS.contains(&op.operator.as_str())
            {
                sets_top_level = true;
            }
            match op.operator.as_str() {
                "q" => {
                    if stack.len() >= MAX_STACK {
                        overflow += 1;
                    } else {
                        stack.push(current.clone());
                    }
                    current.depth = stack.len() + overflow;
                }
                "Q" => {
                    if overflow > 0 {
                        overflow -= 1;
                    } else if let Some(top) = stack.pop() {
                        let in_text = current.in_text;
                        current = top;
                        current.in_text = in_text;
                    } else {
                        stray = true;
                    }
                    current.depth = stack.len() + overflow;
                }
                "cm" => {
                    if let Some(m) = matrix_of(op) {
                        current.ctm = m.multiply(&current.ctm);
                    }
                }
                "BT" => current.in_text = true,
                "ET" => current.in_text = false,
                "Tf" => current.font = Some(Arc::new(op.clone())),
                "gs" => current.has_gs = true,
                _ => {}
            }
        }
        let base_ctm = stack.first().map_or(current.ctm, |s| s.ctm);
        OpStates {
            before,
            end: current,
            base_ctm,
            stray,
            sets_top_level,
        }
    }
}

fn matrix_of(op: &ContentOperation) -> Option<Matrix> {
    if op.operands.len() < 6 {
        return None;
    }
    let mut n = [0.0; 6];
    for (i, slot) in n.iter_mut().enumerate() {
        let Object::Number(number) = &op.operands[op.operands.len() - 6 + i] else {
            return None;
        };
        let v = number.value();
        if !v.is_finite() {
            return None;
        }
        *slot = v;
    }
    Some(Matrix::new(n[0], n[1], n[2], n[3], n[4], n[5]))
}
