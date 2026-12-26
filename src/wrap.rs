//! Where a line may end inside of text (Unicode Standard Annex #14, as browsers use it).

/// Line breaking classes. Kinds that behave alike share one.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    /// Letters, symbols and everything else that keeps together.
    Letter,
    Hebrew,
    Digit,
    /// Ideographs, kana, hangul and emoji: a line may end on both sides.
    Ideograph,
    Open,
    /// Closing punctuation of wide scripts and braces.
    Close,
    /// Closing brackets of narrow scripts, which stay with letters that follow.
    Paren,
    Quote,
    Exclaim,
    /// `. , : ;`
    Infix,
    Slash,
    Hyphen,
    /// A line may end after it.
    After,
    /// The long dash: on both sides.
    Dash,
    /// Not at the beginning of a line.
    Inner,
    /// Signs before and behind numbers.
    Prefix,
    Postfix,
    /// Keeps together what stands around it.
    Glue,
    /// The place where a line may end, without a width.
    Zero,
}
use Class::*;

fn class(c: char) -> Class {
    match c {
        '0'..='9' => Digit,
        'A'..='Z' | 'a'..='z' => Letter,
        '!' | '?' | '\u{61b}' | '\u{61f}' | '\u{6d4}' | '！' | '？' => Exclaim,
        '"' | '\'' | '«' | '»' | '‘' | '’' | '‛' | '“' | '”' | '‟' | '‹' | '›' => Quote,
        '(' | '[' | '{' | '¡' | '¿' | '‚' | '„' | '⁅' | '⁽' | '₍' => Open,
        '（' | '［' | '｛' | '｟' | '｢' | '〈' | '《' | '「' | '『' | '【' | '〔' | '〖' | '〘' | '〚' | '〝' => Open,
        ')' | ']' => Paren,
        '}' | '⁆' | '⁾' | '₎' | '）' | '］' | '｝' | '｠' | '｣' | '〉' | '》' | '」' | '』' | '】' | '〕' | '〗' | '〙' | '〛' | '〞' | '〟' => Close,
        '、' | '。' | '，' | '．' | '｡' | '､' => Close,
        ',' | '.' | ':' | ';' | '\u{37e}' | '\u{589}' | '\u{60c}' | '\u{60d}' | '⁄' => Infix,
        '/' => Slash,
        '-' => Hyphen,
        '|' | '\u{ad}' | '\u{5be}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' | '‐' | '‒' | '–' | '‧' | '\u{205f}' | '\u{3000}' => After,
        '—' => Dash,
        '…' | '‥' | '․' | '⋯' | '々' | '〻' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | '〜' | '゠' | '・' | '：' | '；' | '･' | 'ﾞ' | 'ﾟ' => Inner,
        '$' | '+' | '\\' | '£' | '¤' | '¥' | '±' | '№' | '−' | '∓' | '＄' | '￡' | '￥' | '￦' | '\u{20a0}'..='\u{20cf}' => Prefix,
        '%' | '¢' | '°' | '‰'..='‷' | '℃' | '℉' | '％' | '￠' => Postfix,
        '\u{a0}' | '\u{34f}' | '\u{2007}' | '\u{2011}' | '\u{202f}' | '\u{200d}' | '\u{2060}' | '\u{feff}' => Glue,
        '\u{200b}' => Zero,
        '\u{5d0}'..='\u{5f2}' | '\u{fb1d}'..='\u{fb4f}' => Hebrew,
        '\u{2e80}'..='\u{9fff}' | '\u{a000}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff9f}' => Ideograph,
        '\u{1f000}'..='\u{1fbff}' | '\u{20000}'..='\u{3ffff}' => Ideograph,
        _ => Letter,
    }
}

/// Characters that belong to the one before: accents, forms and skin tones.
fn joins(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{591}'..='\u{5bd}' | '\u{64b}'..='\u{65f}' | '\u{670}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0100}'..='\u{e01ef}')
}

fn wide(c: char) -> bool {
    c >= '\u{2e80}' && (class(c) == Ideograph || matches!(c, '\u{3000}'..='\u{30ff}' | '\u{ff01}'..='\u{ffe6}'))
}

/// Reads a text, also across the boxes it is spread over, and tells where lines may end.
#[derive(Clone, Copy)]
pub struct Wrap {
    /// The two characters before; spaces and boxes count as a space.
    prev: [char; 2],
}
impl Default for Wrap {
    fn default() -> Self {
        Wrap { prev: [' '; 2] }
    }
}
impl Wrap {
    /// Stands for a picture or another box in the line.
    pub const OBJECT: char = '\u{fffc}';

    /// Whether a line may end before `c`. `next` is what follows it, and `keep` does not divide words of wide scripts (`keep-all`).
    #[inline]
    pub fn before(&mut self, c: char, next: impl FnOnce() -> Option<char>, keep: bool) -> bool {
        let b = self.prev[1];
        if c.is_ascii_alphanumeric() && (b.is_ascii_alphanumeric() || b == ' ') {
            // Most of all text.
            self.prev = [b, c];
            return false;
        }
        self.between(c, next(), keep)
    }
    fn between(&mut self, c: char, next: Option<char>, keep: bool) -> bool {
        let [a, b] = self.prev;
        if joins(c) && b != ' ' {
            return b == '\u{200b}';
        }
        self.prev = [b, c];
        if b == ' ' {
            return false;
        }
        if b == Self::OBJECT {
            return true;
        }
        if b.is_ascii() && c.is_ascii() {
            // Programs and addresses are full of signs, so there are fewer places than in other text.
            return match b {
                '-' if c.is_ascii_digit() => a.is_ascii_alphanumeric(),
                '-' => !matches!(c, '!' | '$' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'),
                '?' => !matches!(c, '!' | '"' | '\'' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'),
                '!' | '"' | '#' | '%' | '&' | ')' | '*' | '+' | ',' | '.' | ':' | ';' | '=' | '>' | '\\' | ']' | '|' | '}' | '~' => matches!(c, '(' | '<' | '[' | '{'),
                _ => false,
            };
        }
        let of = |c: char| match class(c) {
            Ideograph if keep => Letter,
            k => k,
        };
        let (x, y) = (of(b), of(c));
        if c == Self::OBJECT {
            return !matches!(x, Open | Quote | Glue);
        }
        let digits = a.is_ascii_digit();
        match (x, y) {
            (Zero, _) => y != Zero,
            (_, Zero) | (Glue, _) | (Open, _) => false,
            (After | Hyphen, Glue) => true,
            (_, Glue) => false,
            // Quotes belong to the text around them, unless that is wide on both sides.
            (Quote, _) => matches!(b, '»' | '’' | '”') && wide(a) && wide(c) && !matches!(y, Close | Exclaim | Inner | After),
            (_, Quote) => matches!(c, '«' | '‘' | '“') && wide(b) && next.is_some_and(wide),
            // A word may begin with one.
            (After | Hyphen, Letter | Hebrew) if matches!(b, '-' | '‐' | '‒' | '–') => a != ' ' && !matches!(class(a), Glue | Zero),
            (_, Close | Paren | Exclaim | Infix | Slash | Inner | After | Hyphen) => false,
            (Dash, Dash) => false,
            (_, Dash) | (Dash | Exclaim | After | Hyphen | Inner, _) => true,
            (Slash, Hebrew) => false,
            (Slash | Close | Paren | Infix, Prefix | Postfix) => !digits,
            (Slash | Close, _) => true,
            (Paren | Infix, Open | Ideograph) => true,
            (Ideograph, Postfix) => false,
            (Ideograph, _) | (_, Ideograph) => x != Prefix,
            (Prefix | Postfix, Prefix | Postfix) => true,
            (Prefix | Postfix, Open) => !(digits || next.is_some_and(|n| n.is_ascii_digit())),
            (_, Open) => wide(c),
            _ => false,
        }
    }
    /// Goes over the letters and digits at the beginning of `t`, between which no line ends, and tells how many there are.
    pub fn skip(&mut self, t: &[u8]) -> usize {
        let n = t.iter().take_while(|c| c.is_ascii_alphanumeric()).count();
        if n > 0 {
            self.prev = [if n > 1 { t[n - 2] as char } else { self.prev[1] }, t[n - 1] as char];
        }
        n
    }
    /// Something else than text stands here.
    pub fn stop(&mut self) {
        *self = Wrap::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with a `|` wherever a line may end.
    fn cut(t: &str, keep: bool) -> String {
        let (mut w, mut out, mut it) = (Wrap::default(), String::new(), t.chars().peekable());
        while let Some(c) = it.next() {
            if w.before(c, || it.peek().copied(), keep) {
                out.push('|');
            }
            out.push(c);
        }
        out
    }

    #[test]
    fn places_where_lines_end() {
        for s in [
            "well-|known", "1-|2", "x(-1)", "-1", "a-|-|b", "–a", "–|1", "https://a.b/c?|d=e&f", "f(x)|[1]", "a,|(b)", "don't", "\"a\"", "3.14%", "$5", "a/b", "é/|é",
            "yes—|no".replace("—", "|—").as_str(), "1–|2", "wait…|what", "a\u{a0}b", "a\u{200b}|!", "a\u{ad}|b",
            "日|本|語、|「あ」|。".replace("」|。", "」。").as_str(), "は|100%|で|す", "A|社", "日|“本”|語", "says “hi”", "한|국|어", "👍🏽|👍", "👨\u{200d}👩", "e\u{301}a",
        ] {
            assert_eq!(cut(&s.replace('|', ""), false), s);
        }
        assert_eq!(cut("한국어, 日本。語", true), "한국어, 日本。|語");
    }
}
