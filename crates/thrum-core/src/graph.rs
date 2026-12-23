//! A small typed, deterministic expression-graph interpreter.
//!
//! Behaviour policies and motor compositions are data: named nodes computing numbers
//! or booleans from named inputs. A document is validated and compiled before it can
//! become active; evaluation is a straight pass over a topologically ordered op list.
//! There are no loops, no user functions and no side effects.
use crate::CoreError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// An operand: a literal number, or a reference to a node (checked first) or an input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Arg {
    Num(f32),
    Ref(String),
}

impl From<f32> for Arg {
    fn from(v: f32) -> Self {
        Arg::Num(v)
    }
}
impl From<&str> for Arg {
    fn from(v: &str) -> Self {
        Arg::Ref(v.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Node {
    Add {
        a: Arg,
        b: Arg,
    },
    Sub {
        a: Arg,
        b: Arg,
    },
    Mul {
        a: Arg,
        b: Arg,
    },
    Div {
        a: Arg,
        b: Arg,
    },
    Min {
        a: Arg,
        b: Arg,
    },
    Max {
        a: Arg,
        b: Arg,
    },
    Neg {
        a: Arg,
    },
    Abs {
        a: Arg,
    },
    /// 1 - a.
    Inv {
        a: Arg,
    },
    Clamp {
        x: Arg,
        lo: Arg,
        hi: Arg,
    },
    Lerp {
        a: Arg,
        b: Arg,
        t: Arg,
    },
    Smoothstep {
        lo: Arg,
        hi: Arg,
        x: Arg,
    },
    /// Piecewise-linear curve through `points` (x ascending), clamped at the ends.
    Curve {
        x: Arg,
        points: Vec<[f32; 2]>,
    },
    Gt {
        a: Arg,
        b: Arg,
    },
    Lt {
        a: Arg,
        b: Arg,
    },
    And {
        a: Arg,
        b: Arg,
    },
    Or {
        a: Arg,
        b: Arg,
    },
    Not {
        a: Arg,
    },
    /// `a` when `cond` is true, else `b`.
    Select {
        cond: Arg,
        a: Arg,
        b: Arg,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphDoc {
    #[serde(default)]
    pub nodes: BTreeMap<String, Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Num,
    Bool,
}

#[derive(Clone, Copy, Debug)]
enum Src {
    Lit(f32),
    Input(usize),
    Slot(usize),
}

#[derive(Clone, Debug)]
enum Op {
    Add(Src, Src),
    Sub(Src, Src),
    Mul(Src, Src),
    Div(Src, Src),
    Min(Src, Src),
    Max(Src, Src),
    Neg(Src),
    Abs(Src),
    Inv(Src),
    Clamp(Src, Src, Src),
    Lerp(Src, Src, Src),
    Smoothstep(Src, Src, Src),
    Curve(Src, Vec<[f32; 2]>),
    Gt(Src, Src),
    Lt(Src, Src),
    And(Src, Src),
    Or(Src, Src),
    Not(Src),
    Select(Src, Src, Src),
}

/// A validated, executable graph bound to a fixed input vocabulary.
#[derive(Clone, Debug)]
pub struct Compiled {
    ops: Vec<Op>,
    slot_of: BTreeMap<String, usize>,
    types: Vec<Ty>,
    inputs: Vec<String>,
}

/// A resolved operand that can be read after [`Compiled::eval`].
#[derive(Clone, Copy, Debug)]
pub struct Handle(Src);

impl Compiled {
    /// Validate and compile `doc` against the allowed `inputs` (all numeric).
    pub fn compile(doc: &GraphDoc, inputs: &[&str]) -> Result<Compiled, CoreError> {
        let input_ix: BTreeMap<&str, usize> = inputs.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        for name in doc.nodes.keys() {
            if input_ix.contains_key(name.as_str()) {
                return Err(CoreError::Graph(format!("node `{name}` shadows an input of the same name")));
            }
        }
        // Topological order by depth-first search with cycle detection.
        let mut order: Vec<&str> = Vec::new();
        let mut mark: BTreeMap<&str, u8> = BTreeMap::new();
        fn refs(n: &Node) -> Vec<&Arg> {
            match n {
                Node::Add { a, b }
                | Node::Sub { a, b }
                | Node::Mul { a, b }
                | Node::Div { a, b }
                | Node::Min { a, b }
                | Node::Max { a, b }
                | Node::Gt { a, b }
                | Node::Lt { a, b }
                | Node::And { a, b }
                | Node::Or { a, b } => vec![a, b],
                Node::Neg { a } | Node::Abs { a } | Node::Inv { a } | Node::Not { a } => vec![a],
                Node::Clamp { x, lo, hi } => vec![x, lo, hi],
                Node::Lerp { a, b, t } => vec![a, b, t],
                Node::Smoothstep { lo, hi, x } => vec![lo, hi, x],
                Node::Curve { x, .. } => vec![x],
                Node::Select { cond, a, b } => vec![cond, a, b],
            }
        }
        fn visit<'a>(name: &'a str, doc: &'a GraphDoc, mark: &mut BTreeMap<&'a str, u8>, order: &mut Vec<&'a str>) -> Result<(), CoreError> {
            match mark.get(name) {
                Some(2) => return Ok(()),
                Some(1) => return Err(CoreError::Graph(format!("cycle through node `{name}`"))),
                _ => {}
            }
            mark.insert(name, 1);
            for arg in refs(&doc.nodes[name]) {
                if let Arg::Ref(r) = arg {
                    if let Some((k, _)) = doc.nodes.get_key_value(r.as_str()) {
                        visit(k.as_str(), doc, mark, order)?;
                    }
                }
            }
            mark.insert(name, 2);
            order.push(name);
            Ok(())
        }
        for name in doc.nodes.keys() {
            visit(name.as_str(), doc, &mut mark, &mut order)?;
        }

        let mut c = Compiled { ops: Vec::new(), slot_of: BTreeMap::new(), types: Vec::new(), inputs: inputs.iter().map(|s| s.to_string()).collect() };
        for name in order {
            let node = &doc.nodes[name];
            let ctx = |what: &str| format!("node `{name}`: {what}");
            let num = |c: &Compiled, a: &Arg| -> Result<Src, CoreError> {
                let (s, t) = c.resolve_in(a, &input_ix).map_err(|e| CoreError::Graph(ctx(&e)))?;
                if t != Ty::Num {
                    return Err(CoreError::Graph(ctx("expected a number, found a boolean")));
                }
                Ok(s)
            };
            let boolean = |c: &Compiled, a: &Arg| -> Result<Src, CoreError> {
                let (s, t) = c.resolve_in(a, &input_ix).map_err(|e| CoreError::Graph(ctx(&e)))?;
                if t != Ty::Bool {
                    return Err(CoreError::Graph(ctx("expected a boolean, found a number")));
                }
                Ok(s)
            };
            let (op, ty) = match node {
                Node::Add { a, b } => (Op::Add(num(&c, a)?, num(&c, b)?), Ty::Num),
                Node::Sub { a, b } => (Op::Sub(num(&c, a)?, num(&c, b)?), Ty::Num),
                Node::Mul { a, b } => (Op::Mul(num(&c, a)?, num(&c, b)?), Ty::Num),
                Node::Div { a, b } => (Op::Div(num(&c, a)?, num(&c, b)?), Ty::Num),
                Node::Min { a, b } => (Op::Min(num(&c, a)?, num(&c, b)?), Ty::Num),
                Node::Max { a, b } => (Op::Max(num(&c, a)?, num(&c, b)?), Ty::Num),
                Node::Neg { a } => (Op::Neg(num(&c, a)?), Ty::Num),
                Node::Abs { a } => (Op::Abs(num(&c, a)?), Ty::Num),
                Node::Inv { a } => (Op::Inv(num(&c, a)?), Ty::Num),
                Node::Clamp { x, lo, hi } => (Op::Clamp(num(&c, x)?, num(&c, lo)?, num(&c, hi)?), Ty::Num),
                Node::Lerp { a, b, t } => (Op::Lerp(num(&c, a)?, num(&c, b)?, num(&c, t)?), Ty::Num),
                Node::Smoothstep { lo, hi, x } => (Op::Smoothstep(num(&c, lo)?, num(&c, hi)?, num(&c, x)?), Ty::Num),
                Node::Curve { x, points } => {
                    if points.is_empty() || points.windows(2).any(|w| w[1][0] < w[0][0]) {
                        return Err(CoreError::Graph(ctx("curve needs at least one point with ascending x")));
                    }
                    (Op::Curve(num(&c, x)?, points.clone()), Ty::Num)
                }
                Node::Gt { a, b } => (Op::Gt(num(&c, a)?, num(&c, b)?), Ty::Bool),
                Node::Lt { a, b } => (Op::Lt(num(&c, a)?, num(&c, b)?), Ty::Bool),
                Node::And { a, b } => (Op::And(boolean(&c, a)?, boolean(&c, b)?), Ty::Bool),
                Node::Or { a, b } => (Op::Or(boolean(&c, a)?, boolean(&c, b)?), Ty::Bool),
                Node::Not { a } => (Op::Not(boolean(&c, a)?), Ty::Bool),
                Node::Select { cond, a, b } => (Op::Select(boolean(&c, cond)?, num(&c, a)?, num(&c, b)?), Ty::Num),
            };
            c.slot_of.insert(name.to_string(), c.ops.len());
            c.ops.push(op);
            c.types.push(ty);
        }
        Ok(c)
    }

    fn resolve_in(&self, a: &Arg, input_ix: &BTreeMap<&str, usize>) -> Result<(Src, Ty), String> {
        match a {
            Arg::Num(v) if v.is_finite() => Ok((Src::Lit(*v), Ty::Num)),
            Arg::Num(_) => Err("literal is not finite".into()),
            Arg::Ref(r) => {
                if let Some(slot) = self.slot_of.get(r) {
                    Ok((Src::Slot(*slot), self.types[*slot]))
                } else if let Some(i) = input_ix.get(r.as_str()) {
                    Ok((Src::Input(*i), Ty::Num))
                } else {
                    Err(format!("unknown reference `{r}` (neither a node nor an input)"))
                }
            }
        }
    }

    /// Resolve a numeric operand (an intent utility or parameter) against this graph.
    pub fn handle(&self, a: &Arg) -> Result<Handle, CoreError> {
        let input_ix: BTreeMap<&str, usize> = self.inputs.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
        let (s, t) = self.resolve_in(a, &input_ix).map_err(CoreError::Graph)?;
        if t != Ty::Num {
            return Err(CoreError::Graph("expected a numeric operand".into()));
        }
        Ok(Handle(s))
    }

    pub fn inputs(&self) -> &[String] {
        &self.inputs
    }

    pub fn node_names(&self) -> impl Iterator<Item = &str> {
        self.slot_of.keys().map(|s| s.as_str())
    }

    /// Evaluate every node. `inputs` must match the vocabulary given at compile time;
    /// `slots` is reused scratch storage (booleans are stored as 0 or 1).
    pub fn eval(&self, inputs: &[f32], slots: &mut Vec<f32>) {
        debug_assert_eq!(inputs.len(), self.inputs.len());
        slots.clear();
        slots.reserve(self.ops.len());
        for op in &self.ops {
            let g = |s: &Src| -> f32 {
                match *s {
                    Src::Lit(v) => v,
                    Src::Input(i) => inputs.get(i).copied().unwrap_or(0.0),
                    Src::Slot(i) => slots[i],
                }
            };
            let b = |v: bool| if v { 1.0 } else { 0.0 };
            let v = match op {
                Op::Add(x, y) => g(x) + g(y),
                Op::Sub(x, y) => g(x) - g(y),
                Op::Mul(x, y) => g(x) * g(y),
                Op::Div(x, y) => {
                    let d = g(y);
                    if d.abs() < 1e-9 {
                        0.0
                    } else {
                        g(x) / d
                    }
                }
                Op::Min(x, y) => g(x).min(g(y)),
                Op::Max(x, y) => g(x).max(g(y)),
                Op::Neg(x) => -g(x),
                Op::Abs(x) => g(x).abs(),
                Op::Inv(x) => 1.0 - g(x),
                Op::Clamp(x, lo, hi) => {
                    let (lo, hi) = (g(lo), g(hi));
                    g(x).max(lo).min(hi.max(lo))
                }
                Op::Lerp(a, c, t) => crate::math::lerp(g(a), g(c), g(t)),
                Op::Smoothstep(lo, hi, x) => crate::math::smoothstep(g(lo), g(hi), g(x)),
                Op::Curve(x, pts) => curve(pts, g(x)),
                Op::Gt(x, y) => b(g(x) > g(y)),
                Op::Lt(x, y) => b(g(x) < g(y)),
                Op::And(x, y) => b(g(x) > 0.5 && g(y) > 0.5),
                Op::Or(x, y) => b(g(x) > 0.5 || g(y) > 0.5),
                Op::Not(x) => b(g(x) <= 0.5),
                Op::Select(c, x, y) => {
                    if g(c) > 0.5 {
                        g(x)
                    } else {
                        g(y)
                    }
                }
            };
            slots.push(if v.is_finite() { v } else { 0.0 });
        }
    }

    /// Read an operand after [`Compiled::eval`].
    pub fn read(&self, h: Handle, inputs: &[f32], slots: &[f32]) -> f32 {
        match h.0 {
            Src::Lit(v) => v,
            Src::Input(i) => inputs.get(i).copied().unwrap_or(0.0),
            Src::Slot(i) => slots.get(i).copied().unwrap_or(0.0),
        }
    }

    /// Value of a named node after evaluation, if it exists.
    pub fn node_value(&self, name: &str, slots: &[f32]) -> Option<f32> {
        self.slot_of.get(name).and_then(|i| slots.get(*i).copied())
    }

    /// All node values by name (for traces and inspection).
    pub fn dump(&self, slots: &[f32]) -> BTreeMap<String, f32> {
        self.slot_of.iter().map(|(k, i)| (k.clone(), slots.get(*i).copied().unwrap_or(0.0))).collect()
    }
}

fn curve(points: &[[f32; 2]], x: f32) -> f32 {
    if x <= points[0][0] {
        return points[0][1];
    }
    for w in points.windows(2) {
        if x <= w[1][0] {
            let span = w[1][0] - w[0][0];
            let t = if span.abs() < 1e-9 { 1.0 } else { (x - w[0][0]) / span };
            return w[0][1] + (w[1][1] - w[0][1]) * t;
        }
    }
    points[points.len() - 1][1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(json: &str) -> GraphDoc {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn evaluates_in_dependency_order() {
        let d = doc(r#"{"nodes":{
            "z_sum":{"op":"add","a":"a_half","b":"x"},
            "a_half":{"op":"mul","a":"x","b":0.5},
            "gate":{"op":"gt","a":"z_sum","b":1.0},
            "out":{"op":"select","cond":"gate","a":10.0,"b":"z_sum"}}}"#);
        let c = Compiled::compile(&d, &["x"]).unwrap();
        let mut slots = Vec::new();
        c.eval(&[0.4], &mut slots);
        assert!((c.node_value("out", &slots).unwrap() - 0.6).abs() < 1e-6);
        c.eval(&[2.0], &mut slots);
        assert_eq!(c.node_value("out", &slots).unwrap(), 10.0);
    }

    #[test]
    fn rejects_cycles_unknown_refs_and_type_errors() {
        let cyc = doc(r#"{"nodes":{"a":{"op":"neg","a":"b"},"b":{"op":"neg","a":"a"}}}"#);
        assert!(Compiled::compile(&cyc, &[]).unwrap_err().to_string().contains("cycle"));
        let unk = doc(r#"{"nodes":{"a":{"op":"neg","a":"nope"}}}"#);
        assert!(Compiled::compile(&unk, &[]).unwrap_err().to_string().contains("unknown reference"));
        let ty = doc(r#"{"nodes":{"g":{"op":"gt","a":1.0,"b":0.0},"a":{"op":"add","a":"g","b":1.0}}}"#);
        assert!(Compiled::compile(&ty, &[]).unwrap_err().to_string().contains("expected a number"));
    }

    #[test]
    fn curve_interpolates_and_clamps() {
        let pts = [[0.0, 1.0], [1.0, 3.0], [2.0, 3.0]];
        assert_eq!(curve(&pts, -1.0), 1.0);
        assert_eq!(curve(&pts, 0.5), 2.0);
        assert_eq!(curve(&pts, 9.0), 3.0);
    }
}
