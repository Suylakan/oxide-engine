/// 100% from-scratch pure-Rust RegExp matcher for OxideJS (no external regex crate).
/// Supports anchors (`^`, `$`, `\b`, `\B`), `.`, `\d \D \w \W \s \S \n \r \t`,
/// character classes `[a-z^]` with full backslash escapes,
/// greedy & lazy quantifiers (`*`, `+`, `?`, `*?`, `+?`, `??`, `{n}`, `{n,}`, `{n,m}`),
/// alternation (`a|b`), capturing groups `(...)`, non-capturing `(?:...)`,
/// positive/negative lookahead (`(?=...)`, `(?!...)`),
/// `i` and `g` flags, and `$1..$9` / `$&` replacements.
#[derive(Debug, Clone)]
pub struct OxideRegex {
    pub pattern: String,
    pub ignore_case: bool,
    pub global: bool,
    pub last_index: usize,
    branches: Vec<Vec<(Atom, Quantifier)>>,
    group_count: usize,
}

#[derive(Debug, Clone)]
pub struct RegexMatch {
    pub start: usize,
    pub end: usize,
    pub full: String,
    pub captures: Vec<Option<String>>,
}

#[derive(Debug, Clone)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

#[derive(Debug, Clone)]
enum Atom {
    StartAnchor,
    EndAnchor,
    WordBoundary,
    NonWordBoundary,
    Any,
    Literal(char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Group {
        index: Option<usize>,
        branches: Vec<Vec<(Atom, Quantifier)>>,
    },
    Lookahead {
        positive: bool,
        branches: Vec<Vec<(Atom, Quantifier)>>,
    },
}

#[derive(Debug, Clone, Copy)]
struct Quantifier {
    min: usize,
    max: Option<usize>,
    lazy: bool,
}

impl Quantifier {
    const ONE: Self = Self {
        min: 1,
        max: Some(1),
        lazy: false,
    };
}

impl OxideRegex {
    pub fn compile(pattern: &str, flags: &str) -> Self {
        let ignore_case = flags.contains('i');
        let global = flags.contains('g');
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0;
        let mut group_count = 0;
        let branches = parse_branches(&chars, &mut pos, &mut group_count, false);
        Self {
            pattern: pattern.to_string(),
            ignore_case,
            global,
            last_index: 0,
            branches,
            group_count,
        }
    }

    #[allow(dead_code)]
    pub fn test(&self, text: &str) -> bool {
        self.exec(text).is_some()
    }

    pub fn exec(&self, text: &str) -> Option<RegexMatch> {
        let chars: Vec<char> = text.chars().collect();
        self.exec_from(&chars, 0)
    }

    pub fn exec_sticky_global(&mut self, text: &str) -> Option<RegexMatch> {
        let chars: Vec<char> = text.chars().collect();
        let start = if self.global { self.last_index } else { 0 };
        if start > chars.len() {
            if self.global {
                self.last_index = 0;
            }
            return None;
        }
        match self.exec_from(&chars, start) {
            Some(m) => {
                if self.global {
                    self.last_index = if m.end > m.start { m.end } else { m.start + 1 };
                }
                Some(m)
            }
            None => {
                if self.global {
                    self.last_index = 0;
                }
                None
            }
        }
    }

    pub fn find_all(&self, text: &str) -> Vec<String> {
        self.exec_all(text).into_iter().map(|m| m.full).collect()
    }

    pub fn exec_all(&self, text: &str) -> Vec<RegexMatch> {
        let chars: Vec<char> = text.chars().collect();
        let mut results = Vec::new();
        let mut pos = 0;
        while pos <= chars.len() {
            let Some(m) = self.exec_from(&chars, pos) else {
                break;
            };
            let next_pos = if m.end > m.start { m.end } else { m.start + 1 };
            results.push(m);
            if !self.global {
                break;
            }
            pos = next_pos;
        }
        results
    }

    pub fn replace(&self, text: &str, replacement: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let matches = self.exec_all(text);
        if matches.is_empty() {
            return text.to_string();
        }
        let mut out = String::new();
        let mut last = 0;
        for m in matches {
            out.extend(&chars[last..m.start]);
            out.push_str(&expand_replacement(replacement, &m));
            last = m.end;
        }
        out.extend(&chars[last..]);
        out
    }

    fn exec_from(&self, chars: &[char], from: usize) -> Option<RegexMatch> {
        for start in from..=chars.len() {
            let mut caps = vec![None; self.group_count];
            let budget = std::cell::Cell::new(80_000usize);
            if let Some(end) = self.match_branches_cont(
                chars,
                start,
                &self.branches,
                &mut caps,
                &budget,
                &|end_pos, _| Some(end_pos),
            ) {
                return Some(RegexMatch {
                    start,
                    end,
                    full: chars[start..end].iter().collect(),
                    captures: caps,
                });
            }
        }
        None
    }

    fn match_branches_cont(
        &self,
        chars: &[char],
        pos: usize,
        branches: &[Vec<(Atom, Quantifier)>],
        caps: &mut Vec<Option<String>>,
        budget: &std::cell::Cell<usize>,
        cont: &dyn Fn(usize, &mut Vec<Option<String>>) -> Option<usize>,
    ) -> Option<usize> {
        for branch in branches {
            if budget.get() == 0 {
                return None;
            }
            let mut trial_caps = caps.clone();
            if let Some(end) =
                self.match_seq_cont(chars, pos, branch, 0, &mut trial_caps, budget, cont)
            {
                *caps = trial_caps;
                return Some(end);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn match_seq_cont(
        &self,
        chars: &[char],
        pos: usize,
        seq: &[(Atom, Quantifier)],
        idx: usize,
        caps: &mut Vec<Option<String>>,
        budget: &std::cell::Cell<usize>,
        cont: &dyn Fn(usize, &mut Vec<Option<String>>) -> Option<usize>,
    ) -> Option<usize> {
        let rem = budget.get();
        if rem == 0 {
            return None;
        }
        budget.set(rem - 1);
        if idx >= seq.len() {
            return cont(pos, caps);
        }
        let (atom, quant) = &seq[idx];
        // Fast path: single occurrence (1, Some(1)) — supports full CPS backtracking into groups!
        if quant.min == 1 && quant.max == Some(1) {
            if let Atom::Group { index, branches } = atom {
                let gidx = *index;
                let start_pos = pos;
                return self.match_branches_cont(
                    chars,
                    pos,
                    branches,
                    caps,
                    budget,
                    &|end_pos, inner_caps| {
                        let mut next_caps = inner_caps.clone();
                        if let Some(gi) = gidx {
                            if gi < next_caps.len() {
                                next_caps[gi] = Some(chars[start_pos..end_pos].iter().collect());
                            }
                        }
                        if let Some(final_end) = self.match_seq_cont(
                            chars,
                            end_pos,
                            seq,
                            idx + 1,
                            &mut next_caps,
                            budget,
                            cont,
                        ) {
                            *inner_caps = next_caps;
                            Some(final_end)
                        } else {
                            None
                        }
                    },
                );
            }
            let mut next_caps = caps.clone();
            if let Some(next_pos) = self.match_atom(chars, pos, atom, &mut next_caps, budget) {
                if let Some(end) =
                    self.match_seq_cont(chars, next_pos, seq, idx + 1, &mut next_caps, budget, cont)
                {
                    *caps = next_caps;
                    return Some(end);
                }
            }
            return None;
        }

        // Optional group (0..=1) with full CPS backtracking into the group
        if quant.min == 0 && quant.max == Some(1) {
            if let Atom::Group { index, branches } = atom {
                let gidx = *index;
                let start_pos = pos;
                let try_present = |c: &mut Vec<Option<String>>, b: &std::cell::Cell<usize>| {
                    let mut trial = c.clone();
                    let res = self.match_branches_cont(
                        chars,
                        pos,
                        branches,
                        &mut trial,
                        b,
                        &|end_pos, inner_caps| {
                            let mut next_caps = inner_caps.clone();
                            if let Some(gi) = gidx {
                                if gi < next_caps.len() {
                                    next_caps[gi] =
                                        Some(chars[start_pos..end_pos].iter().collect());
                                }
                            }
                            if let Some(final_end) = self.match_seq_cont(
                                chars,
                                end_pos,
                                seq,
                                idx + 1,
                                &mut next_caps,
                                b,
                                cont,
                            ) {
                                *inner_caps = next_caps;
                                Some(final_end)
                            } else {
                                None
                            }
                        },
                    );
                    if res.is_some() {
                        *c = trial;
                    }
                    res
                };
                if quant.lazy {
                    if let Some(end) = self.match_seq_cont(chars, pos, seq, idx + 1, caps, budget, cont) {
                        return Some(end);
                    }
                    return try_present(caps, budget);
                } else {
                    if let Some(end) = try_present(caps, budget) {
                        return Some(end);
                    }
                    return self.match_seq_cont(chars, pos, seq, idx + 1, caps, budget, cont);
                }
            }
        }

        // Collect all valid repetition states from 0..=max
        let mut states: Vec<(usize, Vec<Option<String>>)> = Vec::new();
        let mut cur_pos = pos;
        let mut cur_caps = caps.clone();
        if quant.min == 0 {
            states.push((cur_pos, cur_caps.clone()));
        }
        let mut count = 0usize;
        loop {
            if let Some(max) = quant.max {
                if count >= max {
                    break;
                }
            }
            let mut step_caps = cur_caps.clone();
            let Some(next_pos) = self.match_atom(chars, cur_pos, atom, &mut step_caps, budget)
            else {
                break;
            };
            count += 1;
            let zero_width = next_pos == cur_pos;
            cur_pos = next_pos;
            cur_caps = step_caps;
            if count >= quant.min {
                states.push((cur_pos, cur_caps.clone()));
            }
            if zero_width && count >= quant.min {
                break;
            }
        }

        if quant.lazy {
            for (p, mut p_caps) in states {
                if let Some(end) =
                    self.match_seq_cont(chars, p, seq, idx + 1, &mut p_caps, budget, cont)
                {
                    *caps = p_caps;
                    return Some(end);
                }
            }
        } else {
            for (p, mut p_caps) in states.into_iter().rev() {
                if let Some(end) =
                    self.match_seq_cont(chars, p, seq, idx + 1, &mut p_caps, budget, cont)
                {
                    *caps = p_caps;
                    return Some(end);
                }
            }
        }
        None
    }

    fn match_branches(
        &self,
        chars: &[char],
        pos: usize,
        branches: &[Vec<(Atom, Quantifier)>],
        caps: &mut Vec<Option<String>>,
        budget: &std::cell::Cell<usize>,
    ) -> Option<usize> {
        self.match_branches_cont(chars, pos, branches, caps, budget, &|end_pos, _| {
            Some(end_pos)
        })
    }

    fn match_atom(
        &self,
        chars: &[char],
        pos: usize,
        atom: &Atom,
        caps: &mut Vec<Option<String>>,
        budget: &std::cell::Cell<usize>,
    ) -> Option<usize> {
        match atom {
            Atom::StartAnchor => {
                if pos == 0 {
                    Some(pos)
                } else {
                    None
                }
            }
            Atom::EndAnchor => {
                if pos == chars.len() {
                    Some(pos)
                } else {
                    None
                }
            }
            Atom::WordBoundary | Atom::NonWordBoundary => {
                let is_w = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let left = pos > 0 && is_w(chars[pos - 1]);
                let right = pos < chars.len() && is_w(chars[pos]);
                let boundary = left != right;
                if matches!(atom, Atom::WordBoundary) == boundary {
                    Some(pos)
                } else {
                    None
                }
            }
            Atom::Group { index, branches } => {
                let end = self.match_branches(chars, pos, branches, caps, budget)?;
                if let Some(gidx) = index {
                    if *gidx < caps.len() {
                        caps[*gidx] = Some(chars[pos..end].iter().collect());
                    }
                }
                Some(end)
            }
            Atom::Lookahead { positive, branches } => {
                let mut la_caps = caps.clone();
                let matched = self
                    .match_branches(chars, pos, branches, &mut la_caps, budget)
                    .is_some();
                if matched == *positive {
                    if *positive {
                        *caps = la_caps;
                    }
                    Some(pos)
                } else {
                    None
                }
            }
            _ => {
                if pos < chars.len() && self.char_atom_matches(atom, chars[pos]) {
                    Some(pos + 1)
                } else {
                    None
                }
            }
        }
    }

    fn char_atom_matches(&self, atom: &Atom, c: char) -> bool {
        let eq = |a: char, b: char| {
            if self.ignore_case {
                a.to_ascii_lowercase() == b.to_ascii_lowercase()
            } else {
                a == b
            }
        };
        match atom {
            Atom::Any => c != '\n' && c != '\r',
            Atom::Literal(lit) => eq(*lit, c),
            Atom::Digit => c.is_ascii_digit(),
            Atom::NonDigit => !c.is_ascii_digit(),
            Atom::Word => c.is_ascii_alphanumeric() || c == '_',
            Atom::NonWord => !(c.is_ascii_alphanumeric() || c == '_'),
            Atom::Space => c.is_whitespace(),
            Atom::NonSpace => !c.is_whitespace(),
            Atom::Class { negated, items } => {
                let m = items.iter().any(|item| match item {
                    ClassItem::Char(ch) => eq(*ch, c),
                    ClassItem::Range(a, b) => {
                        let lc = if self.ignore_case {
                            c.to_ascii_lowercase()
                        } else {
                            c
                        };
                        let (la, lb) = if self.ignore_case {
                            (a.to_ascii_lowercase(), b.to_ascii_lowercase())
                        } else {
                            (*a, *b)
                        };
                        lc >= la && lc <= lb
                    }
                    ClassItem::Digit => c.is_ascii_digit(),
                    ClassItem::NonDigit => !c.is_ascii_digit(),
                    ClassItem::Word => c.is_ascii_alphanumeric() || c == '_',
                    ClassItem::NonWord => !(c.is_ascii_alphanumeric() || c == '_'),
                    ClassItem::Space => c.is_whitespace(),
                    ClassItem::NonSpace => !c.is_whitespace(),
                });
                if *negated { !m } else { m }
            }
            _ => false,
        }
    }
}

fn expand_replacement(template: &str, m: &RegexMatch) -> String {
    let mut out = String::new();
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() {
            match chars[i + 1] {
                '&' => {
                    out.push_str(&m.full);
                    i += 2;
                    continue;
                }
                '$' => {
                    out.push('$');
                    i += 2;
                    continue;
                }
                d @ '1'..='9' => {
                    let idx = (d as u8 - b'1') as usize;
                    if let Some(Some(cap)) = m.captures.get(idx) {
                        out.push_str(cap);
                    }
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn parse_escaped_char(esc: char) -> char {
    match esc {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'f' => '\u{000C}',
        'v' => '\u{000B}',
        '0' => '\0',
        other => other,
    }
}

fn parse_class_escape(chars: &[char], pos: &mut usize) -> ClassItem {
    *pos += 1; // skip '\'
    if *pos >= chars.len() {
        return ClassItem::Char('\\');
    }
    let esc = chars[*pos];
    *pos += 1;
    match esc {
        'd' => ClassItem::Digit,
        'D' => ClassItem::NonDigit,
        'w' => ClassItem::Word,
        'W' => ClassItem::NonWord,
        's' => ClassItem::Space,
        'S' => ClassItem::NonSpace,
        other => ClassItem::Char(parse_escaped_char(other)),
    }
}

fn parse_quantifier_brace(chars: &[char], pos: &mut usize) -> Option<(usize, Option<usize>)> {
    let save = *pos;
    if *pos >= chars.len() || chars[*pos] != '{' {
        return None;
    }
    *pos += 1;
    let start_n = *pos;
    while *pos < chars.len() && chars[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos == start_n {
        *pos = save;
        return None;
    }
    let min: usize = chars[start_n..*pos]
        .iter()
        .collect::<String>()
        .parse()
        .ok()?;
    if *pos < chars.len() && chars[*pos] == '}' {
        *pos += 1;
        return Some((min, Some(min)));
    }
    if *pos < chars.len() && chars[*pos] == ',' {
        *pos += 1;
        if *pos < chars.len() && chars[*pos] == '}' {
            *pos += 1;
            return Some((min, None));
        }
        let start_m = *pos;
        while *pos < chars.len() && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos > start_m && *pos < chars.len() && chars[*pos] == '}' {
            let max: usize = chars[start_m..*pos]
                .iter()
                .collect::<String>()
                .parse()
                .ok()?;
            *pos += 1;
            return Some((min, Some(max.max(min))));
        }
    }
    *pos = save;
    None
}

fn parse_branches(
    chars: &[char],
    pos: &mut usize,
    group_count: &mut usize,
    in_group: bool,
) -> Vec<Vec<(Atom, Quantifier)>> {
    let mut branches = Vec::new();
    let mut current = Vec::new();
    while *pos < chars.len() {
        match chars[*pos] {
            ')' if in_group => {
                *pos += 1;
                break;
            }
            '|' => {
                *pos += 1;
                branches.push(current);
                current = Vec::new();
            }
            _ => {
                let atom = match chars[*pos] {
                    '^' => {
                        *pos += 1;
                        Atom::StartAnchor
                    }
                    '$' => {
                        *pos += 1;
                        Atom::EndAnchor
                    }
                    '.' => {
                        *pos += 1;
                        Atom::Any
                    }
                    '(' => {
                        *pos += 1;
                        if *pos + 1 < chars.len() && chars[*pos] == '?' {
                            match chars[*pos + 1] {
                                ':' => {
                                    *pos += 2;
                                    let inner = parse_branches(chars, pos, group_count, true);
                                    Atom::Group {
                                        index: None,
                                        branches: inner,
                                    }
                                }
                                '=' => {
                                    *pos += 2;
                                    let inner = parse_branches(chars, pos, group_count, true);
                                    Atom::Lookahead {
                                        positive: true,
                                        branches: inner,
                                    }
                                }
                                '!' => {
                                    *pos += 2;
                                    let inner = parse_branches(chars, pos, group_count, true);
                                    Atom::Lookahead {
                                        positive: false,
                                        branches: inner,
                                    }
                                }
                                _ => {
                                    let id = *group_count;
                                    *group_count += 1;
                                    let inner = parse_branches(chars, pos, group_count, true);
                                    Atom::Group {
                                        index: Some(id),
                                        branches: inner,
                                    }
                                }
                            }
                        } else {
                            let id = *group_count;
                            *group_count += 1;
                            let inner = parse_branches(chars, pos, group_count, true);
                            Atom::Group {
                                index: Some(id),
                                branches: inner,
                            }
                        }
                    }
                    '\\' if *pos + 1 < chars.len() => {
                        *pos += 1;
                        let esc = chars[*pos];
                        *pos += 1;
                        match esc {
                            'd' => Atom::Digit,
                            'D' => Atom::NonDigit,
                            'w' => Atom::Word,
                            'W' => Atom::NonWord,
                            's' => Atom::Space,
                            'S' => Atom::NonSpace,
                            'b' => Atom::WordBoundary,
                            'B' => Atom::NonWordBoundary,
                            other => Atom::Literal(parse_escaped_char(other)),
                        }
                    }
                    '[' => {
                        *pos += 1;
                        let mut negated = false;
                        if *pos < chars.len() && chars[*pos] == '^' {
                            negated = true;
                            *pos += 1;
                        }
                        let mut items = Vec::new();
                        let mut first = true;
                        while *pos < chars.len() && (first || chars[*pos] != ']') {
                            first = false;
                            let item = if chars[*pos] == '\\' {
                                parse_class_escape(chars, pos)
                            } else {
                                let c = chars[*pos];
                                *pos += 1;
                                ClassItem::Char(c)
                            };
                            if let ClassItem::Char(start_c) = item {
                                if *pos + 1 < chars.len()
                                    && chars[*pos] == '-'
                                    && chars[*pos + 1] != ']'
                                {
                                    *pos += 1; // skip '-'
                                    let end_item = if chars[*pos] == '\\' {
                                        parse_class_escape(chars, pos)
                                    } else {
                                        let c = chars[*pos];
                                        *pos += 1;
                                        ClassItem::Char(c)
                                    };
                                    if let ClassItem::Char(end_c) = end_item {
                                        items.push(ClassItem::Range(start_c, end_c));
                                        continue;
                                    } else {
                                        items.push(ClassItem::Char(start_c));
                                        items.push(ClassItem::Char('-'));
                                        items.push(end_item);
                                        continue;
                                    }
                                }
                            }
                            items.push(item);
                        }
                        if *pos < chars.len() && chars[*pos] == ']' {
                            *pos += 1;
                        }
                        Atom::Class { negated, items }
                    }
                    other => {
                        *pos += 1;
                        Atom::Literal(other)
                    }
                };

                let quantifiable = !matches!(
                    atom,
                    Atom::StartAnchor
                        | Atom::EndAnchor
                        | Atom::WordBoundary
                        | Atom::NonWordBoundary
                );
                let mut quant = Quantifier::ONE;
                if quantifiable && *pos < chars.len() {
                    let mut had_q = true;
                    match chars[*pos] {
                        '*' => {
                            *pos += 1;
                            quant = Quantifier {
                                min: 0,
                                max: None,
                                lazy: false,
                            };
                        }
                        '+' => {
                            *pos += 1;
                            quant = Quantifier {
                                min: 1,
                                max: None,
                                lazy: false,
                            };
                        }
                        '?' => {
                            *pos += 1;
                            quant = Quantifier {
                                min: 0,
                                max: Some(1),
                                lazy: false,
                            };
                        }
                        '{' => {
                            if let Some((min, max)) = parse_quantifier_brace(chars, pos) {
                                quant = Quantifier {
                                    min,
                                    max,
                                    lazy: false,
                                };
                            } else {
                                had_q = false;
                            }
                        }
                        _ => {
                            had_q = false;
                        }
                    }
                    if had_q && *pos < chars.len() && chars[*pos] == '?' {
                        *pos += 1;
                        quant.lazy = true;
                    }
                }
                current.push((atom, quant));
            }
        }
    }
    branches.push(current);
    branches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_regex_matches_patterns_and_flags() {
        let re = OxideRegex::compile(r"^\w+@\w+\.[a-z]+$", "i");
        assert!(re.test("Test_1@Oxide.DEV"));
        assert!(!re.test("not-an-email"));

        let nums = OxideRegex::compile(r"\d+", "g");
        assert_eq!(nums.find_all("a12b345c6"), vec!["12", "345", "6"]);

        let cap = OxideRegex::compile(r"(\w+)=(\d+)", "g");
        assert_eq!(cap.replace("a=1 b=2", "$1:$2"), "a:1 b:2");

        let alt = OxideRegex::compile(r"cat|dog", "i");
        assert!(alt.test("My DOG"));
    }

    #[test]
    fn custom_regex_v3_closure_uri_lazy_and_lookahead() {
        // Google Closure URI parser regex
        let uri_re = OxideRegex::compile(
            r"^(?:([^:/?#.]+):)?(?://(?:([^\\/?#]*)@)?([^\\/?#]*?)(?::([0-9]+))?(?=[\\/?#]|$))?([^?#]+)?(?:\?([^#]*))?(?:#([\s\S]*))?$",
            "",
        );
        let m = uri_re
            .exec("https://www.youtube.com/s/_/ytmainappweb/_/js/k=test/m=base?a=1#h")
            .expect("URI regex must match");
        assert_eq!(m.captures[0].as_deref(), Some("https"));
        assert_eq!(m.captures[2].as_deref(), Some("www.youtube.com"));
        assert_eq!(
            m.captures[4].as_deref(),
            Some("/s/_/ytmainappweb/_/js/k=test/m=base")
        );
        assert_eq!(m.captures[5].as_deref(), Some("a=1"));
        assert_eq!(m.captures[6].as_deref(), Some("h"));

        // Bounded quantifier + word boundary
        let hex = OxideRegex::compile(r"\b[0-9a-f]{4,6}\b", "i");
        assert!(hex.test("color: ff00aa;"));
        assert!(!hex.test("color: ff0;"));
    }
}
