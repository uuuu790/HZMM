//! JavaScript regular expressions for the logic ported from TypeScript. The
//! patterns are copied as the TS source wrote them and run with ECMAScript
//! semantics (the regress engine): `\s` is JS whitespace (BOM and NBSP
//! included), `\w` `\d` `\b` are ASCII, `.` and multiline `^` `$` stop at
//! \n \r U+2028 U+2029, and lookahead and backreferences work. Positions are
//! byte offsets into the `&str`.

pub struct Re(regress::Regex);

impl Re {
    /// Panics on a bad pattern: every pattern is a literal in this crate.
    pub fn new(pattern: &str, flags: &str) -> Re {
        match regress::Regex::with_flags(pattern, flags) {
            Ok(r) => Re(r),
            Err(e) => panic!("bad pattern {pattern:?}: {e:?}"),
        }
    }

    /// `re.test(s)`.
    pub fn test(&self, s: &str) -> bool {
        self.0.find(s).is_some()
    }

    /// `re.exec(s)`.
    pub fn exec<'t>(&self, s: &'t str) -> Option<Caps<'t>> {
        self.0.find(s).map(|m| Caps { text: s, m })
    }

    /// `re.exec(s)` with `re.lastIndex = from` (a g / y regex).
    pub fn exec_from<'t>(&self, s: &'t str, from: usize) -> Option<Caps<'t>> {
        if from > s.len() {
            return None;
        }
        self.0.find_from(s, from).next().map(|m| Caps { text: s, m })
    }

    /// `s.matchAll(re)` for a g regex.
    pub fn find_all<'t>(&self, s: &'t str) -> Vec<Caps<'t>> {
        self.0.find_iter(s).map(|m| Caps { text: s, m }).collect()
    }

    /// `s.replace(re, with)` without the g flag: the first match only. `with`
    /// is literal text (no `$1`).
    pub fn replace_first(&self, s: &str, with: &str) -> String {
        match self.0.find(s) {
            Some(m) => format!("{}{}{}", &s[..m.start()], with, &s[m.end()..]),
            None => s.to_string(),
        }
    }

    /// `s.replace(re, with)` with the g flag. `with` is literal text.
    pub fn replace_all(&self, s: &str, with: &str) -> String {
        self.replace_all_with(s, |_| with.to_string())
    }

    /// `s.replace(re, fn)` with the g flag.
    pub fn replace_all_with(&self, s: &str, f: impl Fn(&Caps) -> String) -> String {
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for m in self.0.find_iter(s) {
            out.push_str(&s[last..m.start()]);
            let end = m.end();
            out.push_str(&f(&Caps { text: s, m }));
            last = end;
        }
        out.push_str(&s[last..]);
        out
    }
}

/// One match: group 0 is the whole match.
pub struct Caps<'t> {
    text: &'t str,
    m: regress::Match,
}

impl<'t> Caps<'t> {
    pub fn start(&self) -> usize {
        self.m.start()
    }

    pub fn end(&self) -> usize {
        self.m.end()
    }

    pub fn as_str(&self) -> &'t str {
        &self.text[self.m.range()]
    }

    /// A group's text; None when it took no part in the match (JS undefined).
    pub fn get(&self, i: usize) -> Option<&'t str> {
        self.m.group(i).map(|r| &self.text[r])
    }

    /// A group's text, "" when it took no part in the match.
    pub fn at(&self, i: usize) -> &'t str {
        self.get(i).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn has_javascript_semantics() {
        // \s is JS whitespace: BOM and the ideographic space count.
        assert!(re!(r"^\s+$").test("\u{feff}\u{3000}\t"));
        // \w is ASCII only.
        assert!(!re!(r"^\w$").test("é"));
        // Multiline anchors stop at \r and U+2028 too.
        assert!(re!(r"^b$", "m").test("a\rb\u{2028}c"));
        // `.` stops at line terminators.
        assert!(!re!(r"a.b").test("a\u{2029}b"));
        // Lookahead and backreferences.
        assert!(re!(r"^\[(=*)\[x\]\1\]$").test("[==[x]==]"));
        assert!(!re!(r"^=(?!=)").test("=="));
        assert!(re!(r"^=(?!=)").test("= 1"));
        let m = re!(r"(a)|(b)").exec("b").unwrap();
        assert_eq!((m.get(1), m.get(2)), (None, Some("b")));
        assert_eq!(re!(r"\s+").replace_all(" a  b ", "-"), "-a-b-");
        assert_eq!(re!(r"x*").replace_all("abc", "-"), "-a-b-c-");
    }
}
