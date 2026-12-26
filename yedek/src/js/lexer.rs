#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    // Literals
    Number(f64),
    String(String),
    /// Template literal string (may contain `${...}` expressions).
    Template(String),
    /// Inline regex literal `/pattern/flags`.
    Regex(String, String),
    Ident(String),
    // Keywords
    Var,
    Let,
    Const,
    Function,
    Return,
    If,
    Else,
    While,
    Do,
    For,
    In,
    Of,
    Switch,
    Case,
    Default,
    Break,
    Continue,
    Class,
    Extends,
    Static,
    Import,
    Export,
    True,
    False,
    Null,
    Undefined,
    Typeof,
    Delete,
    Instanceof,
    New,
    This,
    Try,
    Catch,
    Finally,
    Throw,
    Async,
    Await,
    Yield,
    Void,
    // Operators & Punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Dot,
    OptionalChain,
    Spread,
    Comma,
    Semi,
    Colon,
    Question,
    Nullish,
    Arrow,
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    StarStarAssign,
    NullishAssign,
    OrAssign,
    AndAssign,
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    PlusPlus,
    MinusMinus,
    EqEq,
    EqEqEq,
    BangEq,
    BangEqEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Shl,
    Shr,
    UShr,
    AndAnd,
    OrOr,
    Bang,
    BitNot,
    BitAnd,
    BitOr,
    BitXor,
    Eof,
}

pub fn tokenize(src: &str) -> Vec<Token> {
    let mut lex = Lexer {
        bytes: src.as_bytes(),
        src,
        pos: 0,
        last_can_precede_regex: true,
    };
    let mut out = Vec::new();
    loop {
        let tok = lex.next_token();
        let done = tok == Token::Eof;
        lex.last_can_precede_regex = can_precede_regex(&tok);
        out.push(tok);
        if done {
            break;
        }
    }
    out
}

fn can_precede_regex(tok: &Token) -> bool {
    !matches!(
        tok,
        Token::Number(_)
            | Token::String(_)
            | Token::Template(_)
            | Token::Regex(_, _)
            | Token::Ident(_)
            | Token::True
            | Token::False
            | Token::Null
            | Token::Undefined
            | Token::This
            | Token::RParen
            | Token::RBracket
            | Token::PlusPlus
            | Token::MinusMinus
    )
}

struct Lexer<'a> {
    bytes: &'a [u8],
    src: &'a str,
    pos: usize,
    last_can_precede_regex: bool,
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek2(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn peek3(&self) -> Option<u8> {
        self.bytes.get(self.pos + 2).copied()
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'/') && self.peek2() == Some(b'/') {
                self.pos += 2;
                while let Some(b) = self.peek() {
                    self.pos += 1;
                    if b == b'\n' {
                        break;
                    }
                }
                continue;
            }
            if self.peek() == Some(b'/') && self.peek2() == Some(b'*') {
                self.pos += 2;
                while self.pos + 1 < self.bytes.len() {
                    if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                        self.pos += 2;
                        break;
                    }
                    self.pos += 1;
                }
                continue;
            }
            break;
        }
    }

    fn next_token(&mut self) -> Token {
        self.skip_ws_and_comments();
        let Some(b) = self.peek() else {
            return Token::Eof;
        };

        if b == b'"' || b == b'\'' {
            return self.read_string(b, false);
        }
        if b == b'`' {
            return self.read_string(b, true);
        }

        if b == b'/' && self.last_can_precede_regex && self.peek2() != Some(b'/') && self.peek2() != Some(b'*') {
            return self.read_regex();
        }

        if b.is_ascii_digit()
            || (b == b'.' && self.peek2().is_some_and(|c| c.is_ascii_digit()))
        {
            return self.read_number();
        }

        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            return self.read_ident();
        }
        if b == b'#'
            && self
                .peek2()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_' || c == b'$')
        {
            self.pos += 1;
            let start = self.pos;
            while self
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
            {
                self.pos += 1;
            }
            return Token::Ident(format!("#{}", &self.src[start..self.pos]));
        }

        // 3-char operators
        match (b, self.peek2(), self.peek3()) {
            (b'=', Some(b'='), Some(b'=')) => {
                self.pos += 3;
                return Token::EqEqEq;
            }
            (b'!', Some(b'='), Some(b'=')) => {
                self.pos += 3;
                return Token::BangEqEq;
            }
            (b'.', Some(b'.'), Some(b'.')) => {
                self.pos += 3;
                return Token::Spread;
            }
            (b'>', Some(b'>'), Some(b'>')) => {
                self.pos += 3;
                return Token::UShr;
            }
            (b'?', Some(b'?'), Some(b'=')) => {
                self.pos += 3;
                return Token::NullishAssign;
            }
            (b'|', Some(b'|'), Some(b'=')) => {
                self.pos += 3;
                return Token::OrAssign;
            }
            (b'&', Some(b'&'), Some(b'=')) => {
                self.pos += 3;
                return Token::AndAssign;
            }
            (b'*', Some(b'*'), Some(b'=')) => {
                self.pos += 3;
                return Token::StarStarAssign;
            }
            _ => {}
        }

        // 2-char operators
        match (b, self.peek2()) {
            (b'=', Some(b'>')) => {
                self.pos += 2;
                return Token::Arrow;
            }
            (b'=', Some(b'=')) => {
                self.pos += 2;
                return Token::EqEq;
            }
            (b'!', Some(b'=')) => {
                self.pos += 2;
                return Token::BangEq;
            }
            (b'<', Some(b'<')) => {
                self.pos += 2;
                return Token::Shl;
            }
            (b'>', Some(b'>')) => {
                self.pos += 2;
                return Token::Shr;
            }
            (b'<', Some(b'=')) => {
                self.pos += 2;
                return Token::LtEq;
            }
            (b'>', Some(b'=')) => {
                self.pos += 2;
                return Token::GtEq;
            }
            (b'&', Some(b'&')) => {
                self.pos += 2;
                return Token::AndAnd;
            }
            (b'|', Some(b'|')) => {
                self.pos += 2;
                return Token::OrOr;
            }
            (b'?', Some(b'?')) => {
                self.pos += 2;
                return Token::Nullish;
            }
            (b'?', Some(b'.')) => {
                self.pos += 2;
                return Token::OptionalChain;
            }
            (b'*', Some(b'*')) => {
                self.pos += 2;
                return Token::StarStar;
            }
            (b'+', Some(b'+')) => {
                self.pos += 2;
                return Token::PlusPlus;
            }
            (b'-', Some(b'-')) => {
                self.pos += 2;
                return Token::MinusMinus;
            }
            (b'+', Some(b'=')) => {
                self.pos += 2;
                return Token::PlusAssign;
            }
            (b'-', Some(b'=')) => {
                self.pos += 2;
                return Token::MinusAssign;
            }
            (b'*', Some(b'=')) => {
                self.pos += 2;
                return Token::StarAssign;
            }
            (b'/', Some(b'=')) => {
                self.pos += 2;
                return Token::SlashAssign;
            }
            (b'%', Some(b'=')) => {
                self.pos += 2;
                return Token::PercentAssign;
            }
            _ => {}
        }

        self.pos += 1;
        match b {
            b'(' => Token::LParen,
            b')' => Token::RParen,
            b'{' => Token::LBrace,
            b'}' => Token::RBrace,
            b'[' => Token::LBracket,
            b']' => Token::RBracket,
            b'.' => Token::Dot,
            b',' => Token::Comma,
            b';' => Token::Semi,
            b':' => Token::Colon,
            b'?' => Token::Question,
            b'=' => Token::Assign,
            b'+' => Token::Plus,
            b'-' => Token::Minus,
            b'*' => Token::Star,
            b'/' => Token::Slash,
            b'%' => Token::Percent,
            b'<' => Token::Lt,
            b'>' => Token::Gt,
            b'!' => Token::Bang,
            b'~' => Token::BitNot,
            b'&' => Token::BitAnd,
            b'|' => Token::BitOr,
            b'^' => Token::BitXor,
            _ => self.next_token(),
        }
    }

    fn read_regex(&mut self) -> Token {
        self.pos += 1; // opening '/'
        let mut pat = String::new();
        let mut in_class = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                pat.push('\\');
                self.pos += 1;
                let ch = self.src[self.pos..].chars().next().unwrap();
                pat.push(ch);
                self.pos += ch.len_utf8();
                continue;
            }
            if b == b'[' {
                in_class = true;
            } else if b == b']' {
                in_class = false;
            } else if b == b'/' && !in_class {
                self.pos += 1;
                break;
            }
            let ch = self.src[self.pos..].chars().next().unwrap();
            pat.push(ch);
            self.pos += ch.len_utf8();
        }
        let mut flags = String::new();
        while let Some(b) = self.peek() {
            if b.is_ascii_alphabetic() {
                flags.push(b as char);
                self.pos += 1;
            } else {
                break;
            }
        }
        Token::Regex(pat, flags)
    }

    fn read_string(&mut self, quote: u8, is_template: bool) -> Token {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                break;
            }
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 1;
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'0' => out.push('\0'),
                    b'\\' => out.push('\\'),
                    b'\'' => out.push('\''),
                    b'"' => out.push('"'),
                    b'`' => out.push('`'),
                    b'\n' => {}
                    b'\r' => {
                        if self.peek() == Some(b'\n') {
                            self.pos += 1;
                        }
                    }
                    b'x' if self.pos + 2 <= self.bytes.len() => {
                        if let Ok(hex) = std::str::from_utf8(&self.bytes[self.pos..self.pos + 2]) {
                            if let Ok(v) = u32::from_str_radix(hex, 16) {
                                if let Some(ch) = char::from_u32(v) {
                                    out.push(ch);
                                    self.pos += 2;
                                    continue;
                                }
                            }
                        }
                        out.push('x');
                    }
                    b'u' => {
                        if self.peek() == Some(b'{') {
                            self.pos += 1;
                            let hstart = self.pos;
                            while self.peek().is_some_and(|c| c != b'}') {
                                self.pos += 1;
                            }
                            if let Ok(hex) = std::str::from_utf8(&self.bytes[hstart..self.pos]) {
                                if let Ok(v) = u32::from_str_radix(hex, 16) {
                                    if let Some(ch) = char::from_u32(v) {
                                        out.push(ch);
                                    }
                                }
                            }
                            if self.peek() == Some(b'}') {
                                self.pos += 1;
                            }
                        } else if self.pos + 4 <= self.bytes.len() {
                            if let Ok(hex) =
                                std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            {
                                if let Ok(v) = u32::from_str_radix(hex, 16) {
                                    if let Some(ch) = char::from_u32(v) {
                                        out.push(ch);
                                        self.pos += 4;
                                        continue;
                                    }
                                }
                            }
                            out.push('u');
                        }
                    }
                    other => out.push(other as char),
                }
            } else {
                let ch = self.src[self.pos..].chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        if is_template {
            Token::Template(out)
        } else {
            Token::String(out)
        }
    }

    fn read_number(&mut self) -> Token {
        let start = self.pos;
        if self.peek() == Some(b'0') && matches!(self.peek2(), Some(b'x' | b'X')) {
            self.pos += 2;
            let hex_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_hexdigit() || b == b'_') {
                self.pos += 1;
            }
            let clean: String = self.src[hex_start..self.pos].chars().filter(|&c| c != '_').collect();
            let n = u64::from_str_radix(&clean, 16).unwrap_or(0) as f64;
            return Token::Number(n);
        }
        if self.peek() == Some(b'0') && matches!(self.peek2(), Some(b'b' | b'B')) {
            self.pos += 2;
            let bin_start = self.pos;
            while self.peek().is_some_and(|b| matches!(b, b'0' | b'1' | b'_')) {
                self.pos += 1;
            }
            let clean: String = self.src[bin_start..self.pos].chars().filter(|&c| c != '_').collect();
            let n = u64::from_str_radix(&clean, 2).unwrap_or(0) as f64;
            return Token::Number(n);
        }
        if self.peek() == Some(b'0') && matches!(self.peek2(), Some(b'o' | b'O')) {
            self.pos += 2;
            let oct_start = self.pos;
            while self.peek().is_some_and(|b| matches!(b, b'0'..=b'7' | b'_')) {
                self.pos += 1;
            }
            let clean: String = self.src[oct_start..self.pos].chars().filter(|&c| c != '_').collect();
            let n = u64::from_str_radix(&clean, 8).unwrap_or(0) as f64;
            return Token::Number(n);
        }
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_digit() || b == b'.' || b == b'_')
        {
            self.pos += 1;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit() || b == b'_') {
                self.pos += 1;
            }
        }
        let clean: String = self.src[start..self.pos].chars().filter(|&c| c != '_').collect();
        let n = clean.parse::<f64>().unwrap_or(0.0);
        Token::Number(n)
    }

    fn read_ident(&mut self) -> Token {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        {
            self.pos += 1;
        }
        let s = &self.src[start..self.pos];
        match s {
            "var" => Token::Var,
            "let" => Token::Let,
            "const" => Token::Const,
            "function" => Token::Function,
            "return" => Token::Return,
            "if" => Token::If,
            "else" => Token::Else,
            "while" => Token::While,
            "do" => Token::Do,
            "for" => Token::For,
            "in" => Token::In,
            "of" => Token::Of,
            "switch" => Token::Switch,
            "case" => Token::Case,
            "default" => Token::Default,
            "break" => Token::Break,
            "continue" => Token::Continue,
            "class" => Token::Class,
            "extends" => Token::Extends,
            "static" => Token::Static,
            "import" => Token::Import,
            "export" => Token::Export,
            "true" => Token::True,
            "false" => Token::False,
            "null" => Token::Null,
            "undefined" => Token::Undefined,
            "typeof" => Token::Typeof,
            "delete" => Token::Delete,
            "instanceof" => Token::Instanceof,
            "new" => Token::New,
            "this" => Token::This,
            "try" => Token::Try,
            "catch" => Token::Catch,
            "finally" => Token::Finally,
            "throw" => Token::Throw,
            "async" => Token::Async,
            "await" => Token::Await,
            "yield" => Token::Yield,
            "void" => Token::Void,
            _ => Token::Ident(s.to_string()),
        }
    }
}
