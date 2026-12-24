//! utils/safe-expr.ts — the arithmetic behind schema-description `{eval:}`
//! tokens ("{eval: value * 60} per minute").
//!
//! Schema files ship INSIDE untrusted mod folders, so a description is
//! attacker-controlled: this parses a tiny math-only grammar by hand and can
//! at worst yield a number or fail — it never runs anything.
//!
//!   expr   = term   (('+' | '-') term)*
//!   term   = factor (('*' | '/' | '%') factor)*
//!   factor = NUMBER | 'value' | '(' expr ')' | ('+' | '-') factor

/// Nesting deeper than this fails (JS failed it with a stack overflow, much
/// deeper; here an overflow would end the app).
const MAX_DEPTH: usize = 500;

struct Parser<'a> {
    tokens: Vec<&'a str>,
    pos: usize,
    value: f64,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.pos).copied()
    }

    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(op @ ("+" | "-")) = self.peek() {
            self.pos += 1;
            let r = self.term()?;
            v = if op == "+" { v + r } else { v - r };
        }
        Some(v)
    }

    fn term(&mut self) -> Option<f64> {
        let mut v = self.factor()?;
        while let Some(op @ ("*" | "/" | "%")) = self.peek() {
            self.pos += 1;
            let r = self.factor()?;
            v = match op {
                "*" => v * r,
                "/" => v / r,
                _ => v % r,
            };
        }
        Some(v)
    }

    fn factor(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let v = self.factor_inner();
        self.depth -= 1;
        v
    }

    fn factor_inner(&mut self) -> Option<f64> {
        let t = self.peek()?; // out of tokens: the same failure as junk input
        match t {
            "+" => {
                self.pos += 1;
                self.factor()
            }
            "-" => {
                self.pos += 1;
                self.factor().map(|v| -v)
            }
            "(" => {
                self.pos += 1;
                let v = self.expr()?;
                let close = self.peek();
                self.pos += 1;
                (close == Some(")")).then_some(v) // unbalanced parentheses
            }
            "value" => {
                self.pos += 1;
                Some(self.value)
            }
            num => {
                // parseFloat: "1." is 1; operators are NaN (an unexpected token).
                let n = num.parse::<f64>().ok().filter(|n| !n.is_nan())?;
                self.pos += 1;
                Some(n)
            }
        }
    }
}

/// The expression's value with `value` bound, or None when it is malformed,
/// unsupported, or not a finite number.
pub fn eval_arithmetic(expr: &str, value: f64) -> Option<f64> {
    let matches = re!(r"\d+\.?\d*|\.\d+|value|[+\-*/%()]").find_all(expr);
    let tokens: Vec<&str> = matches.iter().map(|m| m.as_str()).collect();
    // Anything other than recognized tokens + whitespace (identifiers,
    // strings, brackets, semicolons) fails here, before parsing.
    if tokens.is_empty() || tokens.concat() != re!(r"\s+").replace_all(expr, "") {
        return None;
    }
    let mut p = Parser { tokens, pos: 0, value, depth: 0 };
    let result = p.expr()?;
    if p.pos != p.tokens.len() {
        return None; // trailing tokens: malformed
    }
    result.is_finite().then_some(result)
}

#[cfg(test)]
mod tests {
    use super::eval_arithmetic;

    #[test]
    fn substitutes_the_value_variable() {
        assert_eq!(eval_arithmetic("value", 7.0), Some(7.0));
        assert_eq!(eval_arithmetic("value * 2", 5.0), Some(10.0));
        assert_eq!(eval_arithmetic("value + 1", 10.0), Some(11.0));
    }

    #[test]
    fn honors_precedence_and_parentheses() {
        assert_eq!(eval_arithmetic("(value + 1) * 3", 2.0), Some(9.0));
        assert_eq!(eval_arithmetic("value + 1 * 3", 2.0), Some(5.0));
        assert_eq!(eval_arithmetic("100 / value", 4.0), Some(25.0));
        assert_eq!(eval_arithmetic("value % 10", 23.0), Some(3.0));
        assert_eq!(eval_arithmetic("-value % 3", 7.0), Some(-1.0));
    }

    #[test]
    fn handles_unary_minus_plus_and_decimals() {
        assert_eq!(eval_arithmetic("-value", 5.0), Some(-5.0));
        assert_eq!(eval_arithmetic("3.5 * 2", 0.0), Some(7.0));
        assert_eq!(eval_arithmetic(".5 + .5", 0.0), Some(1.0));
        assert_eq!(eval_arithmetic("1. + +2", 0.0), Some(3.0));
    }

    #[test]
    fn non_finite_and_malformed_are_none() {
        for (expr, value) in [("1 / 0", 0.0), ("value / 0", 5.0), ("", 0.0), ("()", 0.0), ("1 +", 0.0), ("(1 + 2", 0.0), ("1 2", 0.0), ("1e5", 0.0)] {
            assert_eq!(eval_arithmetic(expr, value), None, "{expr}");
        }
        // Nesting too deep fails instead of overflowing the stack.
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(eval_arithmetic(&deep, 0.0), None);
        assert_eq!(eval_arithmetic(&"-".repeat(5000), 0.0), None);
    }

    #[test]
    fn rejects_code_injection() {
        for expr in [
            "window",
            "globalThis",
            "alert(1)",
            "eval(\"1\")",
            "value.constructor",
            "value.constructor(\"return process\")()",
            "value[\"constructor\"]",
            "this",
            "fetch(\"http://x\")",
            "window.api.settings.set(\"x\", 1)",
            "1;2",
            "1,2",
            "`${value}`",
            "value || alert(1)",
            "[].constructor",
            "Function(\"return 1\")",
        ] {
            assert_eq!(eval_arithmetic(expr, 5.0), None, "{expr}");
        }
    }
}