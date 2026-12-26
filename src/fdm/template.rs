//! Fills in the printer's own scripts (start, end, layer change) the way OrcaSlicer, Bambu
//! Studio and PrusaSlicer scripts expect: `{name}` and `[name]` placeholders, sums such as
//! `{print_bed_max[1]*0.8}`, `min(...)` and `max(...)`, and `{if ...}`, `{elsif ...}`,
//! `{else}`, `{endif}` blocks. Printer profiles brought over from those slicers keep working
//! without being rewritten by hand.
//!
//! A placeholder this file can't fill would reach the printer as text it can't read, and
//! Klipper stops the print on such a line. So the line is turned into a comment instead, and
//! the slice gets a warning naming the placeholder.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Bool(bool),
    Text(String),
    List(Vec<Value>),
}

impl Value {
    fn num(&self) -> Result<f64, String> {
        match self {
            Value::Num(n) => Ok(*n),
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::Text(t) => t.trim().parse().map_err(|_| format!("\"{t}\" is not a number")),
            Value::List(_) => Err("a list needs an index, such as [0]".into()),
        }
    }

    fn truth(&self) -> Result<bool, String> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Num(n) => Ok(*n != 0.0),
            Value::Text(t) => Ok(!t.is_empty()),
            Value::List(_) => Err("a list needs an index, such as [0]".into()),
        }
    }

    /// How a value is written into the G-code: whole numbers without a decimal point,
    /// others with up to four decimals.
    fn text(&self) -> String {
        match self {
            Value::Num(n) => {
                if (n - n.round()).abs() < 1e-9 && n.abs() < 1e15 {
                    format!("{}", n.round() as i64)
                } else {
                    let s = format!("{n:.4}");
                    s.trim_end_matches('0').trim_end_matches('.').to_string()
                }
            }
            Value::Bool(b) => b.to_string(),
            Value::Text(t) => t.clone(),
            Value::List(l) => l.iter().map(Value::text).collect::<Vec<_>>().join(","),
        }
    }
}

/// The values a script can use, by name.
#[derive(Clone, Debug, Default)]
pub struct Vars(HashMap<String, Value>);

impl Vars {
    pub fn set(&mut self, name: &str, v: Value) {
        self.0.insert(name.to_string(), v);
    }
    pub fn num(&mut self, name: &str, n: f64) {
        self.set(name, Value::Num(n));
    }
    pub fn nums(&mut self, name: &str, n: impl IntoIterator<Item = f64>) {
        self.set(name, Value::List(n.into_iter().map(Value::Num).collect()));
    }
    pub fn text(&mut self, name: &str, t: &str) {
        self.set(name, Value::Text(t.to_string()));
    }
}

fn lookup<'a>(vars: &[&'a Vars], name: &str) -> Option<&'a Value> {
    vars.iter().find_map(|v| v.0.get(name))
}

/// Fills in `script`. `vars` are searched in order, so a layer's own values can come before
/// the print's. Each placeholder that can't be filled adds a line to `warnings`.
pub fn fill(script: &str, vars: &[&Vars], warnings: &mut Vec<String>) -> String {
    if !script.contains(['{', '[']) {
        return script.to_string();
    }
    // One entry per open {if}: is this branch printed, and has any branch of it been taken.
    let mut stack: Vec<(bool, bool)> = Vec::new();
    let live = |stack: &[(bool, bool)]| stack.iter().all(|s| s.0);
    let mut out = String::with_capacity(script.len());
    // Lines that hold a placeholder we couldn't fill: they become comments at the end.
    let mut broken_lines: Vec<usize> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut rest = script;
    while let Some(i) = rest.find(['{', '[']) {
        let (before, from) = rest.split_at(i);
        if live(&stack) {
            out.push_str(before);
        }
        let close = if from.starts_with('{') { '}' } else { ']' };
        let open = if close == '}' { '{' } else { '[' };
        let end = from.find(close).filter(|&e| !from[1..e].contains(['\n', open]));
        // An opening mark with no closing one on its line is plain text.
        let Some(end) = end else {
            if live(&stack) {
                out.push_str(&from[..1]);
            }
            rest = &from[1..];
            continue;
        };
        let inner = &from[1..end];
        let whole = &from[..=end];
        // A bracket is only a placeholder when it holds a single name, such as
        // `[bed_mesh_algo]`; anything else, such as `[0]`, stays as it is.
        if close == ']' {
            let name = inner.trim();
            if !is_name(name) {
                if live(&stack) {
                    out.push('[');
                }
                rest = &from[1..];
                continue;
            }
            rest = &from[end + 1..];
            if live(&stack) {
                match lookup(vars, name) {
                    Some(v) => out.push_str(&v.text()),
                    None => {
                        out.push_str(whole);
                        // Only names like Orca's (with an underscore) count as missing, so a
                        // word in square brackets outside a comment isn't flagged.
                        if name.contains('_') && !in_comment(&out) {
                            broken_lines.push(out.matches('\n').count());
                            missing.push(whole.to_string());
                        }
                    }
                }
            }
            continue;
        }
        rest = &from[end + 1..];
        let word = inner.trim_start();
        let keyword = |k: &str| word.strip_prefix(k).filter(|r| r.is_empty() || r.starts_with(|c: char| c.is_whitespace() || c == '('));
        if let Some(cond) = keyword("if") {
            let outer = live(&stack);
            let yes = outer && test(cond, vars, whole, &mut missing);
            stack.push((yes, yes));
        } else if let Some(cond) = keyword("elsif") {
            let outer = live(&stack[..stack.len().saturating_sub(1)]);
            match stack.last_mut() {
                Some(top) => {
                    let yes = outer && !top.1 && test(cond, vars, whole, &mut missing);
                    top.0 = yes;
                    top.1 |= yes;
                }
                None => missing.push(whole.to_string()),
            }
        } else if word.trim() == "else" {
            match stack.last_mut() {
                Some(top) => {
                    top.0 = !top.1;
                    top.1 = true;
                }
                None => missing.push(whole.to_string()),
            }
        } else if word.trim() == "endif" {
            if stack.pop().is_none() {
                missing.push(whole.to_string());
            }
        } else if live(&stack) {
            match eval(inner, vars) {
                Ok(v) => out.push_str(&v.text()),
                Err(_) => {
                    out.push_str(whole);
                    if !in_comment(&out) {
                        broken_lines.push(out.matches('\n').count());
                        missing.push(whole.to_string());
                    }
                }
            }
        }
    }
    if live(&stack) {
        out.push_str(rest);
    }
    if !stack.is_empty() {
        missing.push("{if} without {endif}".into());
    }
    if !broken_lines.is_empty() {
        out = out
            .split('\n')
            .enumerate()
            .map(|(n, l)| if broken_lines.contains(&n) { format!("; {l}") } else { l.to_string() })
            .collect::<Vec<_>>()
            .join("\n");
    }
    missing.dedup();
    for m in missing {
        warnings.push(format!("The printer's script uses {m}, which HybridSlicer can't fill in. That part was left out: check the printer's scripts."));
    }
    out
}

fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether the end of `out` is inside a G-code comment.
fn in_comment(out: &str) -> bool {
    out.rsplit('\n').next().unwrap_or("").contains(';')
}

/// The condition of an {if} or {elsif}; one that can't be worked out counts as false.
fn test(cond: &str, vars: &[&Vars], whole: &str, missing: &mut Vec<String>) -> bool {
    match eval(cond, vars).and_then(|v| v.truth()) {
        Ok(b) => b,
        Err(_) => {
            missing.push(whole.to_string());
            false
        }
    }
}

/// Works out one expression.
pub fn eval(src: &str, vars: &[&Vars]) -> Result<Value, String> {
    let toks = tokens(src)?;
    let mut p = Parser { toks: &toks, at: 0, vars };
    let v = p.or()?;
    if p.at != toks.len() {
        return Err(format!("unexpected {:?}", toks[p.at]));
    }
    Ok(v)
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Name(String),
    Op(&'static str),
}

fn tokens(s: &str) -> Result<Vec<Tok>, String> {
    const OPS: [&str; 19] = ["<=", ">=", "==", "!=", "&&", "||", "<", ">", "+", "-", "*", "/", "%", "(", ")", "[", "]", ",", "!"];
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            out.push(Tok::Num(s[start..i].parse().map_err(|_| format!("bad number {}", &s[start..i]))?));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(s[start..i].to_string()));
        } else if c == '"' {
            let end = s[i + 1..].find('"').ok_or("a text without its closing \"")? + i + 1;
            out.push(Tok::Str(s[i + 1..end].to_string()));
            i = end + 1;
        } else if let Some(op) = OPS.iter().find(|o| s[i..].starts_with(**o)) {
            out.push(Tok::Op(op));
            i += op.len();
        } else {
            return Err(format!("unexpected {c}"));
        }
    }
    Ok(out)
}

struct Parser<'a> {
    toks: &'a [Tok],
    at: usize,
    vars: &'a [&'a Vars],
}

impl Parser<'_> {
    fn peek_op(&self, ops: &[&str]) -> Option<&'static str> {
        match self.toks.get(self.at) {
            Some(Tok::Op(o)) if ops.contains(o) => Some(o),
            Some(Tok::Name(n)) if ops.contains(&n.as_str()) => ["and", "or", "not"].into_iter().find(|w| w == n),
            _ => None,
        }
    }

    fn expect(&mut self, op: &str) -> Result<(), String> {
        if self.peek_op(&[op]).is_some() {
            self.at += 1;
            Ok(())
        } else {
            Err(format!("expected {op}"))
        }
    }

    fn or(&mut self) -> Result<Value, String> {
        let mut v = self.and()?;
        while self.peek_op(&["||", "or"]).is_some() {
            self.at += 1;
            let r = self.and()?;
            v = Value::Bool(v.truth()? || r.truth()?);
        }
        Ok(v)
    }

    fn and(&mut self) -> Result<Value, String> {
        let mut v = self.not()?;
        while self.peek_op(&["&&", "and"]).is_some() {
            self.at += 1;
            let r = self.not()?;
            v = Value::Bool(v.truth()? && r.truth()?);
        }
        Ok(v)
    }

    fn not(&mut self) -> Result<Value, String> {
        if self.peek_op(&["!", "not"]).is_some() {
            self.at += 1;
            return Ok(Value::Bool(!self.not()?.truth()?));
        }
        self.compare()
    }

    fn compare(&mut self) -> Result<Value, String> {
        let a = self.sum()?;
        let Some(op) = self.peek_op(&["<", ">", "<=", ">=", "==", "!="]) else { return Ok(a) };
        self.at += 1;
        let b = self.sum()?;
        if let (Value::Text(x), Value::Text(y)) = (&a, &b) {
            return match op {
                "==" => Ok(Value::Bool(x == y)),
                "!=" => Ok(Value::Bool(x != y)),
                _ => Err("texts can only be compared with == and !=".into()),
            };
        }
        let (x, y) = (a.num()?, b.num()?);
        Ok(Value::Bool(match op {
            "<" => x < y,
            ">" => x > y,
            "<=" => x <= y,
            ">=" => x >= y,
            "==" => (x - y).abs() < 1e-9,
            _ => (x - y).abs() >= 1e-9,
        }))
    }

    fn sum(&mut self) -> Result<Value, String> {
        let mut v = self.product()?;
        while let Some(op) = self.peek_op(&["+", "-"]) {
            self.at += 1;
            let r = self.product()?;
            v = match (op, &v, &r) {
                ("+", Value::Text(a), _) => Value::Text(a.clone() + &r.text()),
                ("+", _, Value::Text(b)) => Value::Text(v.text() + b),
                ("+", _, _) => Value::Num(v.num()? + r.num()?),
                _ => Value::Num(v.num()? - r.num()?),
            };
        }
        Ok(v)
    }

    fn product(&mut self) -> Result<Value, String> {
        let mut v = self.unary()?;
        while let Some(op) = self.peek_op(&["*", "/", "%"]) {
            self.at += 1;
            let (a, b) = (v.num()?, self.unary()?.num()?);
            v = Value::Num(match op {
                "*" => a * b,
                _ if b == 0.0 => return Err("division by zero".into()),
                "/" => a / b,
                _ => a % b,
            });
        }
        Ok(v)
    }

    fn unary(&mut self) -> Result<Value, String> {
        if self.peek_op(&["-"]).is_some() {
            self.at += 1;
            return Ok(Value::Num(-self.unary()?.num()?));
        }
        if self.peek_op(&["+"]).is_some() {
            self.at += 1;
        }
        let mut v = self.primary()?;
        while self.peek_op(&["["]).is_some() {
            self.at += 1;
            let i = self.or()?.num()?;
            self.expect("]")?;
            v = match v {
                Value::List(l) => l.get(i.max(0.0) as usize).or(l.last()).cloned().ok_or("an empty list")?,
                // A single value stands for every tool, as when the print has one filament.
                other => other,
            };
        }
        Ok(v)
    }

    fn primary(&mut self) -> Result<Value, String> {
        let t = self.toks.get(self.at).cloned().ok_or("the expression ends too early")?;
        self.at += 1;
        match t {
            Tok::Num(n) => Ok(Value::Num(n)),
            Tok::Str(s) => Ok(Value::Text(s)),
            Tok::Op("(") => {
                let v = self.or()?;
                self.expect(")")?;
                Ok(v)
            }
            Tok::Name(n) if self.peek_op(&["("]).is_some() => {
                self.at += 1;
                let mut args = Vec::new();
                if self.peek_op(&[")"]).is_none() {
                    loop {
                        args.push(self.or()?);
                        if self.peek_op(&[","]).is_none() {
                            break;
                        }
                        self.at += 1;
                    }
                }
                self.expect(")")?;
                let nums = args.iter().map(Value::num).collect::<Result<Vec<f64>, String>>()?;
                let one = || nums.first().copied().ok_or(format!("{n}() needs a number"));
                Ok(Value::Num(match n.as_str() {
                    "min" if !nums.is_empty() => nums.iter().copied().fold(f64::MAX, f64::min),
                    "max" if !nums.is_empty() => nums.iter().copied().fold(f64::MIN, f64::max),
                    "abs" => one()?.abs(),
                    "int" => one()?.trunc(),
                    "round" => one()?.round(),
                    _ => return Err(format!("unknown function {n}")),
                }))
            }
            Tok::Name(n) if n == "true" => Ok(Value::Bool(true)),
            Tok::Name(n) if n == "false" => Ok(Value::Bool(false)),
            Tok::Name(n) => lookup(self.vars, &n).cloned().ok_or(format!("unknown name {n}")),
            Tok::Op(o) => Err(format!("unexpected {o}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vars {
        let mut v = Vars::default();
        v.num("max_layer_z", 33.4);
        v.num("printable_height", 265.0);
        v.num("travel_speed", 300.0);
        v.num("z_offset", 0.0);
        v.nums("print_bed_max", [230.0, 230.0]);
        v.nums("adaptive_bed_mesh_min", [30.6, 75.0]);
        v.nums("bed_mesh_probe_count", [5.0, 3.0]);
        v.text("bed_mesh_algo", "lagrange");
        v.set("filament_type", Value::List(vec![Value::Text("PLA".into())]));
        v.num("initial_extruder", 0.0);
        v
    }

    fn run(s: &str) -> (String, Vec<String>) {
        let mut w = Vec::new();
        let v = vars();
        (fill(s, &[&v], &mut w), w)
    }

    #[test]
    fn sums_and_functions_are_worked_out() {
        let (out, w) = run("G1 X5 Y{print_bed_max[1]*0.8} F{travel_speed*60}\nG1 Z{z_offset+min(max_layer_z+2, printable_height)} F600");
        assert_eq!(out, "G1 X5 Y184 F18000\nG1 Z35.4 F600");
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn orca_bed_mesh_line_is_filled_in_both_forms() {
        let (out, w) = run("BED_MESH_CALIBRATE mesh_min={adaptive_bed_mesh_min[0]},{adaptive_bed_mesh_min[1]} ALGORITHM=[bed_mesh_algo] PROBE_COUNT={bed_mesh_probe_count[0]},{bed_mesh_probe_count[1]}");
        assert_eq!(out, "BED_MESH_CALIBRATE mesh_min=30.6,75 ALGORITHM=lagrange PROBE_COUNT=5,3");
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn if_blocks_pick_one_branch() {
        let s = "{if max_layer_z < printable_height-10}A{elsif true}B{else}C{endif}|{if max_layer_z > 100}A{elsif max_layer_z > 30}B{else}C{endif}|{if not (max_layer_z > 1)}A{else}C{endif}";
        assert_eq!(run(s).0, "A|B|C");
        assert_eq!(run("{if filament_type[initial_extruder]==\"PLA\"}M106 S255{endif}").0, "M106 S255");
        // Nested blocks inside a branch that is not taken print nothing.
        assert_eq!(run("{if false}{if true}X{else}Y{endif}{else}Z{endif}").0, "Z");
    }

    #[test]
    fn an_unknown_placeholder_comments_its_line_out_and_warns() {
        let (out, w) = run("G28\nG1 X{curr_bed_x} Y10\nM104 S0 ; keep {notes} here\nM84 [unknown_thing]");
        assert_eq!(out, "G28\n; G1 X{curr_bed_x} Y10\nM104 S0 ; keep {notes} here\n; M84 [unknown_thing]");
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].contains("{curr_bed_x}"));
        // An {if} that can't be worked out leaves its block out, and says so.
        let (out, w) = run("A{if curr_bed_type==\"Textured PEI Plate\"}B{endif}C");
        assert_eq!((out.as_str(), w.len()), ("AC", 1));
    }

    #[test]
    fn plain_scripts_and_gcode_brackets_are_left_alone() {
        let s = "G28 ; home\nM190 S60\nSET_GCODE_VARIABLE MACRO=X VARIABLE=a VALUE=[0]";
        assert_eq!(run(s), (s.to_string(), vec![]));
    }

    #[test]
    fn numbers_are_written_without_trailing_zeros() {
        let v = Vars::default();
        assert_eq!(eval("0.1+0.2", &[&v]).unwrap().text(), "0.3");
        assert_eq!(eval("7/2", &[&v]).unwrap().text(), "3.5");
        assert_eq!(eval("2*3", &[&v]).unwrap().text(), "6");
        assert_eq!(eval("-(1.25)", &[&v]).unwrap().text(), "-1.25");
    }
}
