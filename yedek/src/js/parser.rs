use crate::js::ast::{
    AssignOp, BinaryOp, ClassField, ClassMethod, Expr, MethodKind, ObjectProp, Param, Pattern,
    Stmt, UnaryOp,
};
use crate::js::lexer::{Token, tokenize};

pub fn parse_script(src: &str) -> Vec<Stmt> {
    let tokens = tokenize(src);
    let mut p = Parser {
        tokens,
        pos: 0,
        skips: Vec::new(),
    };
    p.parse_program()
}

pub fn parse_script_with_diag(src: &str) -> (Vec<Stmt>, Vec<String>) {
    let tokens = tokenize(src);
    let mut p = Parser {
        tokens,
        pos: 0,
        skips: Vec::new(),
    };
    let stmts = p.parse_program();
    (stmts, p.skips)
}

pub fn parse_expression_str(src: &str) -> Option<Expr> {
    let tokens = tokenize(src);
    let mut p = Parser {
        tokens,
        pos: 0,
        skips: Vec::new(),
    };
    p.parse_expr()
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    skips: Vec<String>,
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    fn peek2(&self) -> &Token {
        self.tokens.get(self.pos + 1).unwrap_or(&Token::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, expected: &Token) -> bool {
        if self.peek() == expected {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_semi(&mut self) {
        self.eat(&Token::Semi);
    }

    fn parse_program(&mut self) -> Vec<Stmt> {
        let mut stmts = Vec::new();
        while *self.peek() != Token::Eof {
            let before = self.pos;
            if let Some(s) = self.parse_stmt() {
                stmts.push(s);
            }
            if self.pos == before {
                if self.skips.len() < 12 {
                    let lo = self.pos.saturating_sub(3);
                    let hi = (self.pos + 5).min(self.tokens.len());
                    self.skips.push(format!("pos={} {:?}", self.pos, &self.tokens[lo..hi]));
                }
                self.bump();
            }
        }
        stmts
    }

    fn parse_block_stmts(&mut self) -> Vec<Stmt> {
        let mut stmts = Vec::new();
        self.eat(&Token::LBrace);
        while *self.peek() != Token::RBrace && *self.peek() != Token::Eof {
            let before = self.pos;
            if let Some(s) = self.parse_stmt() {
                stmts.push(s);
            }
            if self.pos == before {
                if self.skips.len() < 12 {
                    let lo = self.pos.saturating_sub(3);
                    let hi = (self.pos + 5).min(self.tokens.len());
                    self.skips.push(format!("pos={} {:?}", self.pos, &self.tokens[lo..hi]));
                }
                self.bump();
            }
        }
        self.eat(&Token::RBrace);
        stmts
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        while self.eat(&Token::Semi) {}
        match self.peek() {
            Token::Eof | Token::RBrace => None,
            Token::Var | Token::Let | Token::Const => self.parse_var_decl(),
            Token::Async if *self.peek2() == Token::Function => {
                self.bump();
                self.parse_fn_decl(true)
            }
            Token::Function => self.parse_fn_decl(false),
            Token::Class => self.parse_class_decl(),
            Token::Import => self.parse_import_stmt(),
            Token::Export => self.parse_export_stmt(),
            Token::LBrace => Some(Stmt::Block(self.parse_block_stmts())),
            Token::If => self.parse_if(),
            Token::While => self.parse_while(),
            Token::Do => self.parse_do_while(),
            Token::For => self.parse_for(),
            Token::Switch => self.parse_switch(),
            Token::Return => {
                self.bump();
                let val = if matches!(self.peek(), Token::Semi | Token::RBrace | Token::Eof) {
                    None
                } else {
                    self.parse_expr()
                };
                self.eat_semi();
                Some(Stmt::Return(val))
            }
            Token::Break => {
                self.bump();
                let label = if let Token::Ident(_) = self.peek() {
                    if let Token::Ident(l) = self.bump() {
                        Some(l)
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.eat_semi();
                Some(Stmt::Break(label))
            }
            Token::Continue => {
                self.bump();
                let label = if let Token::Ident(_) = self.peek() {
                    if let Token::Ident(l) = self.bump() {
                        Some(l)
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.eat_semi();
                Some(Stmt::Continue(label))
            }
            Token::Try => self.parse_try(),
            Token::Throw => {
                self.bump();
                let e = self.parse_expr().unwrap_or(Expr::Undefined);
                self.eat_semi();
                Some(Stmt::Throw(e))
            }
            Token::Ident(_) if *self.peek2() == Token::Colon => {
                if let Token::Ident(label) = self.bump() {
                    self.bump(); // ':'
                    let body = self.parse_stmt().unwrap_or(Stmt::Block(Vec::new()));
                    Some(Stmt::Labeled {
                        label,
                        body: Box::new(body),
                    })
                } else {
                    None
                }
            }
            _ => {
                let expr = self.parse_expr()?;
                self.eat_semi();
                Some(Stmt::Expr(expr))
            }
        }
    }

    fn parse_pattern(&mut self) -> Option<Pattern> {
        match self.peek() {
            Token::Ident(_) => {
                if let Token::Ident(n) = self.bump() {
                    Some(Pattern::Ident(n))
                } else {
                    None
                }
            }
            Token::LBracket => {
                self.bump();
                let mut names = Vec::new();
                while *self.peek() != Token::RBracket && *self.peek() != Token::Eof {
                    let is_rest = self.eat(&Token::Spread);
                    if let Token::Ident(n) = self.bump() {
                        names.push(if is_rest { format!("...{n}") } else { n });
                    }
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                }
                self.eat(&Token::RBracket);
                Some(Pattern::Array(names))
            }
            Token::LBrace => {
                self.bump();
                let mut pairs = Vec::new();
                while *self.peek() != Token::RBrace && *self.peek() != Token::Eof {
                    if let Token::Ident(key) = self.bump() {
                        let alias = if self.eat(&Token::Colon) {
                            if let Token::Ident(a) = self.bump() {
                                a
                            } else {
                                key.clone()
                            }
                        } else {
                            key.clone()
                        };
                        let default = if self.eat(&Token::Assign) {
                            self.parse_assign()
                        } else {
                            None
                        };
                        pairs.push((key, alias, default));
                    }
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                }
                self.eat(&Token::RBrace);
                Some(Pattern::Object(pairs))
            }
            _ => None,
        }
    }

    fn parse_var_decl(&mut self) -> Option<Stmt> {
        let is_var = self.bump() == Token::Var; // var/let/const
        let mut decls = Vec::new();
        loop {
            let Some(pattern) = self.parse_pattern() else {
                break;
            };
            let init = if self.eat(&Token::Assign) {
                self.parse_assign()
            } else {
                None
            };
            decls.push(Stmt::VarDecl {
                pattern,
                init,
                is_var,
            });
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.eat_semi();
        if decls.len() == 1 {
            decls.into_iter().next()
        } else if decls.is_empty() {
            None
        } else {
            Some(Stmt::Block(decls))
        }
    }

    fn parse_fn_decl(&mut self, is_async: bool) -> Option<Stmt> {
        self.bump(); // function
        let is_generator = self.eat(&Token::Star);
        let name = match self.peek() {
            Token::Ident(_) => {
                if let Token::Ident(n) = self.bump() {
                    n
                } else {
                    String::new()
                }
            }
            _ => return None,
        };
        let params = self.parse_param_list();
        let body = self.parse_block_stmts();
        Some(Stmt::FnDecl {
            name,
            params,
            body,
            is_async,
            is_generator,
        })
    }

    fn parse_class_decl(&mut self) -> Option<Stmt> {
        self.bump(); // class
        let name = match self.bump() {
            Token::Ident(n) => n,
            _ => return None,
        };
        let parent = if self.eat(&Token::Extends) {
            match self.bump() {
                Token::Ident(p) => Some(p),
                _ => None,
            }
        } else {
            None
        };
        self.eat(&Token::LBrace);
        let mut methods = Vec::new();
        let mut fields = Vec::new();
        while *self.peek() != Token::RBrace && *self.peek() != Token::Eof {
            while self.eat(&Token::Semi) {}
            if *self.peek() == Token::RBrace {
                break;
            }
            let is_static = self.eat(&Token::Static);
            let is_async = self.eat(&Token::Async);
            let mut kind = MethodKind::Normal;
            if let Token::Ident(s) = self.peek().clone() {
                if (s == "get" || s == "set") && matches!(self.peek2(), Token::Ident(_)) {
                    self.bump();
                    kind = if s == "get" {
                        MethodKind::Getter
                    } else {
                        MethodKind::Setter
                    };
                }
            }
            let mname = match token_as_prop_name(self.bump()) {
                Some(s) => s,
                None => continue,
            };
            if *self.peek() == Token::LParen {
                let params = self.parse_param_list();
                let body = self.parse_block_stmts();
                methods.push(ClassMethod {
                    name: mname,
                    params,
                    body,
                    is_async,
                    is_static,
                    kind,
                });
            } else {
                let init = if self.eat(&Token::Assign) {
                    self.parse_expr()
                } else {
                    None
                };
                self.eat_semi();
                fields.push(ClassField {
                    name: mname,
                    init,
                    is_static,
                });
            }
        }
        self.eat(&Token::RBrace);
        Some(Stmt::ClassDecl {
            name,
            parent,
            methods,
            fields,
        })
    }

    fn parse_import_stmt(&mut self) -> Option<Stmt> {
        self.bump(); // import
        // Consume until ';' or string literal source
        while !matches!(self.peek(), Token::Semi | Token::Eof) {
            if matches!(self.bump(), Token::String(_)) {
                break;
            }
        }
        self.eat_semi();
        Some(Stmt::Block(Vec::new()))
    }

    fn parse_export_stmt(&mut self) -> Option<Stmt> {
        self.bump(); // export
        if self.eat(&Token::Default) {
            if matches!(self.peek(), Token::Function | Token::Async | Token::Class) {
                return self.parse_stmt();
            }
            let e = self.parse_expr().unwrap_or(Expr::Undefined);
            self.eat_semi();
            return Some(Stmt::Expr(e));
        }
        if *self.peek() == Token::LBrace {
            while !matches!(self.peek(), Token::RBrace | Token::Eof) {
                self.bump();
            }
            self.eat(&Token::RBrace);
            self.eat_semi();
            return Some(Stmt::Block(Vec::new()));
        }
        self.parse_stmt()
    }

    fn parse_param_list(&mut self) -> Vec<Param> {
        let mut params = Vec::new();
        self.eat(&Token::LParen);
        while *self.peek() != Token::RParen && *self.peek() != Token::Eof {
            let rest = self.eat(&Token::Spread);
            if let Token::Ident(name) = self.bump() {
                let default = if self.eat(&Token::Assign) {
                    self.parse_assign()
                } else {
                    None
                };
                params.push(Param {
                    name,
                    rest,
                    default,
                });
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.eat(&Token::RParen);
        params
    }

    fn parse_if(&mut self) -> Option<Stmt> {
        self.bump();
        self.eat(&Token::LParen);
        let cond = self.parse_expr().unwrap_or(Expr::Bool(false));
        self.eat(&Token::RParen);
        let then_branch = self.parse_stmt().unwrap_or(Stmt::Block(Vec::new()));
        let else_branch = if self.eat(&Token::Else) {
            self.parse_stmt().map(Box::new)
        } else {
            None
        };
        Some(Stmt::If {
            cond,
            then_branch: Box::new(then_branch),
            else_branch,
        })
    }

    fn parse_while(&mut self) -> Option<Stmt> {
        self.bump();
        self.eat(&Token::LParen);
        let cond = self.parse_expr().unwrap_or(Expr::Bool(false));
        self.eat(&Token::RParen);
        let body = self.parse_stmt().unwrap_or(Stmt::Block(Vec::new()));
        Some(Stmt::While {
            cond,
            body: Box::new(body),
        })
    }

    fn parse_do_while(&mut self) -> Option<Stmt> {
        self.bump(); // do
        let body = self.parse_stmt().unwrap_or(Stmt::Block(Vec::new()));
        self.eat(&Token::While);
        self.eat(&Token::LParen);
        let cond = self.parse_expr().unwrap_or(Expr::Bool(false));
        self.eat(&Token::RParen);
        self.eat_semi();
        Some(Stmt::DoWhile {
            body: Box::new(body),
            cond,
        })
    }

    fn parse_for(&mut self) -> Option<Stmt> {
        self.bump(); // for
        self.eat(&Token::LParen);

        // Check for `for (let/const/var x of/in expr)`
        let save = self.pos;
        if matches!(self.peek(), Token::Var | Token::Let | Token::Const) {
            self.bump();
        }
        if let Token::Ident(var_name) = self.peek().clone() {
            if matches!(self.peek2(), Token::Of | Token::In) {
                self.bump(); // ident
                let is_of = self.bump() == Token::Of;
                let rhs = self.parse_expr().unwrap_or(Expr::Undefined);
                self.eat(&Token::RParen);
                let body = self.parse_stmt().unwrap_or(Stmt::Block(Vec::new()));
                return Some(if is_of {
                    Stmt::ForOf {
                        var_name,
                        iterable: rhs,
                        body: Box::new(body),
                    }
                } else {
                    Stmt::ForIn {
                        var_name,
                        object: rhs,
                        body: Box::new(body),
                    }
                });
            }
        }
        self.pos = save;

        // Classic C-style `for (init; cond; update)`
        let init = if self.eat(&Token::Semi) {
            None
        } else if matches!(self.peek(), Token::Var | Token::Let | Token::Const) {
            self.parse_var_decl().map(Box::new)
        } else {
            let e = self.parse_expr().map(|ex| Box::new(Stmt::Expr(ex)));
            self.eat_semi();
            e
        };
        let cond = if self.eat(&Token::Semi) {
            None
        } else {
            let c = self.parse_expr();
            self.eat_semi();
            c
        };
        let update = if *self.peek() == Token::RParen {
            None
        } else {
            self.parse_expr()
        };
        self.eat(&Token::RParen);
        let body = self.parse_stmt().unwrap_or(Stmt::Block(Vec::new()));
        Some(Stmt::For {
            init,
            cond,
            update,
            body: Box::new(body),
        })
    }

    fn parse_switch(&mut self) -> Option<Stmt> {
        self.bump(); // switch
        self.eat(&Token::LParen);
        let expr = self.parse_expr().unwrap_or(Expr::Undefined);
        self.eat(&Token::RParen);
        self.eat(&Token::LBrace);
        let mut cases = Vec::new();
        while *self.peek() != Token::RBrace && *self.peek() != Token::Eof {
            let case_expr = if self.eat(&Token::Case) {
                let e = self.parse_expr();
                self.eat(&Token::Colon);
                e
            } else if self.eat(&Token::Default) {
                self.eat(&Token::Colon);
                None
            } else {
                self.bump();
                continue;
            };
            let mut stmts = Vec::new();
            while !matches!(
                self.peek(),
                Token::Case | Token::Default | Token::RBrace | Token::Eof
            ) {
                let before = self.pos;
                if let Some(s) = self.parse_stmt() {
                    stmts.push(s);
                }
                if self.pos == before {
                    self.bump();
                }
            }
            cases.push((case_expr, stmts));
        }
        self.eat(&Token::RBrace);
        Some(Stmt::Switch { expr, cases })
    }

    fn parse_try(&mut self) -> Option<Stmt> {
        self.bump();
        let try_body = self.parse_block_stmts();
        let mut catch_var = None;
        let mut catch_body = Vec::new();
        if self.eat(&Token::Catch) {
            if self.eat(&Token::LParen) {
                if let Token::Ident(n) = self.bump() {
                    catch_var = Some(n);
                }
                self.eat(&Token::RParen);
            }
            catch_body = self.parse_block_stmts();
        }
        let finally_body = if self.eat(&Token::Finally) {
            self.parse_block_stmts()
        } else {
            Vec::new()
        };
        Some(Stmt::TryCatch {
            try_body,
            catch_var,
            catch_body,
            finally_body,
        })
    }

    fn parse_expr(&mut self) -> Option<Expr> {
        let first = self.parse_assign()?;
        if *self.peek() != Token::Comma {
            return Some(first);
        }
        let mut exprs = vec![first];
        while self.eat(&Token::Comma) {
            if let Some(next) = self.parse_assign() {
                exprs.push(next);
            } else {
                break;
            }
        }
        if exprs.len() == 1 {
            exprs.into_iter().next()
        } else {
            Some(Expr::Sequence(exprs))
        }
    }

    fn parse_assign(&mut self) -> Option<Expr> {
        if *self.peek() == Token::Async {
            let save = self.pos;
            self.bump();
            if *self.peek() == Token::Function {
                self.bump();
                let is_generator = self.eat(&Token::Star);
                let name = if let Token::Ident(_) = self.peek() {
                    if let Token::Ident(n) = self.bump() {
                        Some(n)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let params = self.parse_param_list();
                let body = self.parse_block_stmts();
                return Some(Expr::Function {
                    name,
                    params,
                    body,
                    is_async: true,
                    is_generator,
                });
            }
            if let Token::Ident(_) = self.peek() {
                if *self.peek2() == Token::Arrow {
                    if let Token::Ident(param) = self.bump() {
                        self.bump();
                        return Some(self.parse_arrow_body(
                            vec![Param {
                                name: param,
                                rest: false,
                                default: None,
                            }],
                            true,
                        ));
                    }
                }
            }
            if *self.peek() == Token::LParen {
                if let Some(params) = self.try_parse_arrow_params() {
                    return Some(self.parse_arrow_body(params, true));
                }
            }
            self.pos = save;
        }
        if let Token::Ident(_) = self.peek() {
            if *self.peek2() == Token::Arrow {
                if let Token::Ident(param) = self.bump() {
                    self.bump();
                    return Some(self.parse_arrow_body(
                        vec![Param {
                            name: param,
                            rest: false,
                            default: None,
                        }],
                        false,
                    ));
                }
            }
        }
        if *self.peek() == Token::LParen {
            if let Some(params) = self.try_parse_arrow_params() {
                return Some(self.parse_arrow_body(params, false));
            }
        }

        let left = self.parse_ternary()?;
        let op = match self.peek() {
            Token::Assign => Some(AssignOp::Assign),
            Token::PlusAssign => Some(AssignOp::AddAssign),
            Token::MinusAssign => Some(AssignOp::SubAssign),
            Token::StarAssign => Some(AssignOp::MulAssign),
            Token::SlashAssign => Some(AssignOp::DivAssign),
            Token::PercentAssign => Some(AssignOp::ModAssign),
            Token::StarStarAssign => Some(AssignOp::PowAssign),
            Token::NullishAssign => Some(AssignOp::NullishAssign),
            Token::OrAssign => Some(AssignOp::OrAssign),
            Token::AndAssign => Some(AssignOp::AndAssign),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let val = self.parse_assign()?;
            return Some(Expr::Assign {
                target: Box::new(left),
                op,
                value: Box::new(val),
            });
        }
        Some(left)
    }

    fn try_parse_arrow_params(&mut self) -> Option<Vec<Param>> {
        let save = self.pos;
        self.bump(); // '('
        let mut params = Vec::new();
        while *self.peek() != Token::RParen {
            let rest = self.eat(&Token::Spread);
            match self.bump() {
                Token::Ident(name) => {
                    let default = if self.eat(&Token::Assign) {
                        self.parse_expr()
                    } else {
                        None
                    };
                    params.push(Param {
                        name,
                        rest,
                        default,
                    });
                }
                _ => {
                    self.pos = save;
                    return None;
                }
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        if !self.eat(&Token::RParen) || !self.eat(&Token::Arrow) {
            self.pos = save;
            return None;
        }
        Some(params)
    }

    fn parse_arrow_body(&mut self, params: Vec<Param>, is_async: bool) -> Expr {
        let body = if *self.peek() == Token::LBrace {
            self.parse_block_stmts()
        } else {
            let expr = self.parse_assign().unwrap_or(Expr::Undefined);
            vec![Stmt::Return(Some(expr))]
        };
        Expr::Function {
            name: None,
            params,
            body,
            is_async,
            is_generator: false,
        }
    }

    fn parse_ternary(&mut self) -> Option<Expr> {
        let cond = self.parse_nullish()?;
        if self.eat(&Token::Question) {
            let then_expr = self.parse_assign()?;
            self.eat(&Token::Colon);
            let else_expr = self.parse_assign()?;
            return Some(Expr::Ternary {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Some(cond)
    }

    fn parse_nullish(&mut self) -> Option<Expr> {
        let mut left = self.parse_or()?;
        while self.eat(&Token::Nullish) {
            let right = self.parse_or()?;
            left = Expr::Binary {
                op: BinaryOp::Nullish,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_or(&mut self) -> Option<Expr> {
        let mut left = self.parse_and()?;
        while self.eat(&Token::OrOr) {
            let right = self.parse_and()?;
            left = Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_and(&mut self) -> Option<Expr> {
        let mut left = self.parse_bitwise()?;
        while self.eat(&Token::AndAnd) {
            let right = self.parse_bitwise()?;
            left = Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_bitwise(&mut self) -> Option<Expr> {
        let mut left = self.parse_equality()?;
        loop {
            let op = match self.peek() {
                Token::BitOr => BinaryOp::BitOr,
                Token::BitXor => BinaryOp::BitXor,
                Token::BitAnd => BinaryOp::BitAnd,
                _ => break,
            };
            self.bump();
            let right = self.parse_equality()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_equality(&mut self) -> Option<Expr> {
        let mut left = self.parse_comparison()?;
        loop {
            let op = match self.peek() {
                Token::EqEq => BinaryOp::Eq,
                Token::EqEqEq => BinaryOp::StrictEq,
                Token::BangEq => BinaryOp::Ne,
                Token::BangEqEq => BinaryOp::StrictNe,
                _ => break,
            };
            self.bump();
            let right = self.parse_comparison()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_comparison(&mut self) -> Option<Expr> {
        let mut left = self.parse_shift()?;
        loop {
            let op = match self.peek() {
                Token::Lt => BinaryOp::Lt,
                Token::LtEq => BinaryOp::LtEq,
                Token::Gt => BinaryOp::Gt,
                Token::GtEq => BinaryOp::GtEq,
                Token::In => BinaryOp::In,
                Token::Instanceof => BinaryOp::Instanceof,
                _ => break,
            };
            self.bump();
            let right = self.parse_shift()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_shift(&mut self) -> Option<Expr> {
        let mut left = self.parse_add()?;
        loop {
            let op = match self.peek() {
                Token::Shl => BinaryOp::Shl,
                Token::Shr => BinaryOp::Shr,
                Token::UShr => BinaryOp::UShr,
                _ => break,
            };
            self.bump();
            let right = self.parse_add()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_add(&mut self) -> Option<Expr> {
        let mut left = self.parse_mul()?;
        loop {
            let op = match self.peek() {
                Token::Plus => BinaryOp::Add,
                Token::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_mul()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_mul(&mut self) -> Option<Expr> {
        let mut left = self.parse_pow()?;
        loop {
            let op = match self.peek() {
                Token::Star => BinaryOp::Mul,
                Token::Slash => BinaryOp::Div,
                Token::Percent => BinaryOp::Mod,
                _ => break,
            };
            self.bump();
            let right = self.parse_pow()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_pow(&mut self) -> Option<Expr> {
        let left = self.parse_unary()?;
        if self.eat(&Token::StarStar) {
            let right = self.parse_pow()?;
            return Some(Expr::Binary {
                op: BinaryOp::Pow,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Some(left)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        match self.peek() {
            Token::Await => {
                self.bump();
                Some(Expr::Await(Box::new(self.parse_unary()?)))
            }
            Token::Yield => {
                self.bump();
                let val = if matches!(
                    self.peek(),
                    Token::Semi | Token::RBrace | Token::RParen | Token::Comma | Token::Eof
                ) {
                    None
                } else {
                    self.parse_expr().map(Box::new)
                };
                Some(Expr::Yield(val))
            }
            Token::BitNot => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::BitNot,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Void => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::Void,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Bang => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Minus => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Plus => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::Pos,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Typeof => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::Typeof,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::Delete => {
                self.bump();
                Some(Expr::Unary {
                    op: UnaryOp::Delete,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Token::PlusPlus => {
                self.bump();
                Some(Expr::Update {
                    target: Box::new(self.parse_postfix()?),
                    increment: true,
                    prefix: true,
                })
            }
            Token::MinusMinus => {
                self.bump();
                Some(Expr::Update {
                    target: Box::new(self.parse_postfix()?),
                    increment: false,
                    prefix: true,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek() {
                Token::Dot | Token::OptionalChain => {
                    let optional = self.bump() == Token::OptionalChain;
                    let prop = match self.bump() {
                        Token::Ident(s) => s,
                        tok => format!("{tok:?}").to_ascii_lowercase(),
                    };
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property: prop,
                        optional,
                    };
                }
                Token::LBracket => {
                    self.bump();
                    let index = self.parse_expr().unwrap_or(Expr::Undefined);
                    self.eat(&Token::RBracket);
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                    };
                }
                Token::LParen => {
                    self.bump();
                    let mut args = Vec::new();
                    while *self.peek() != Token::RParen && *self.peek() != Token::Eof {
                        let is_spread = self.eat(&Token::Spread);
                        if let Some(a) = self.parse_assign() {
                            args.push(if is_spread {
                                Expr::Spread(Box::new(a))
                            } else {
                                a
                            });
                        }
                        if !self.eat(&Token::Comma) {
                            break;
                        }
                    }
                    self.eat(&Token::RParen);
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                    };
                }
                Token::PlusPlus => {
                    self.bump();
                    expr = Expr::Update {
                        target: Box::new(expr),
                        increment: true,
                        prefix: false,
                    };
                }
                Token::MinusMinus => {
                    self.bump();
                    expr = Expr::Update {
                        target: Box::new(expr),
                        increment: false,
                        prefix: false,
                    };
                }
                _ => break,
            }
        }
        Some(expr)
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        match self.bump() {
            Token::Number(n) => Some(Expr::Number(n)),
            Token::String(s) => Some(Expr::String(s)),
            Token::Template(s) => Some(Expr::Template(s)),
            Token::Regex(p, f) => Some(Expr::Regex(p, f)),
            Token::True => Some(Expr::Bool(true)),
            Token::False => Some(Expr::Bool(false)),
            Token::Null => Some(Expr::Null),
            Token::Undefined => Some(Expr::Undefined),
            Token::This => Some(Expr::This),
            Token::Ident(s) => Some(Expr::Ident(s)),
            Token::LParen => {
                let inner = self.parse_expr();
                self.eat(&Token::RParen);
                inner
            }
            Token::LBracket => {
                let mut items = Vec::new();
                while *self.peek() != Token::RBracket && *self.peek() != Token::Eof {
                    if *self.peek() == Token::Comma {
                        items.push(Expr::Undefined);
                        self.bump();
                        continue;
                    }
                    let is_spread = self.eat(&Token::Spread);
                    if let Some(e) = self.parse_assign() {
                        items.push(if is_spread {
                            Expr::Spread(Box::new(e))
                        } else {
                            e
                        });
                    }
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                }
                self.eat(&Token::RBracket);
                Some(Expr::Array(items))
            }
            Token::LBrace => {
                let mut props = Vec::new();
                while *self.peek() != Token::RBrace && *self.peek() != Token::Eof {
                    if self.eat(&Token::Spread) {
                        if let Some(e) = self.parse_assign() {
                            props.push(ObjectProp::Spread(e));
                        }
                        if !self.eat(&Token::Comma) {
                            break;
                        }
                        continue;
                    }
                    if self.eat(&Token::LBracket) {
                        let key_expr = self.parse_expr().unwrap_or(Expr::Undefined);
                        self.eat(&Token::RBracket);
                        let val_expr = if self.eat(&Token::Colon) {
                            self.parse_assign().unwrap_or(Expr::Undefined)
                        } else if *self.peek() == Token::LParen {
                            let params = self.parse_param_list();
                            let body = self.parse_block_stmts();
                            Expr::Function {
                                name: None,
                                params,
                                body,
                                is_async: false,
                                is_generator: false,
                            }
                        } else {
                            Expr::Undefined
                        };
                        props.push(ObjectProp::Computed(key_expr, val_expr));
                        if !self.eat(&Token::Comma) {
                            break;
                        }
                        continue;
                    }
                    // Check for getter / setter syntax `{ get x() {}, set x(v) {} }`
                    if let Token::Ident(kw) = self.peek().clone() {
                        if (kw == "get" || kw == "set")
                            && matches!(self.peek2(), Token::Ident(_) | Token::String(_))
                        {
                            self.bump(); // get / set
                            let name = match self.bump() {
                                Token::Ident(k) | Token::String(k) => k,
                                _ => break,
                            };
                        let params = self.parse_param_list();
                        let body = self.parse_block_stmts();
                        if kw == "get" {
                            props.push(ObjectProp::Getter(name, body));
                        } else {
                            let param = params
                                .into_iter()
                                .next()
                                .map(|p| p.name)
                                .unwrap_or_else(|| "v".into());
                            props.push(ObjectProp::Setter(name, param, body));
                        }
                            if !self.eat(&Token::Comma) {
                                break;
                            }
                            continue;
                        }
                    }
                    let is_async = *self.peek() == Token::Async
                        && !matches!(self.peek2(), Token::Colon | Token::Comma | Token::RBrace);
                    if is_async {
                        self.bump();
                    }
                    let Some(key) = token_as_prop_name(self.bump()) else {
                        break;
                    };
                    let val = if self.eat(&Token::Colon) {
                        self.parse_assign().unwrap_or(Expr::Undefined)
                    } else if *self.peek() == Token::LParen {
                        // Shorthand method `{ foo(x) { ... } }`
                        let params = self.parse_param_list();
                        let body = self.parse_block_stmts();
                        Expr::Function {
                            name: None,
                            params,
                            body,
                            is_async,
                            is_generator: false,
                        }
                    } else {
                        Expr::Ident(key.clone())
                    };
                    props.push(ObjectProp::Prop(key, val));
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                }
                self.eat(&Token::RBrace);
                Some(Expr::Object(props))
            }
            Token::New => {
                let mut callee = self.parse_primary()?;
                while *self.peek() == Token::Dot {
                    self.bump();
                    let prop = match self.bump() {
                        Token::Ident(s) => s,
                        tok => format!("{tok:?}").to_ascii_lowercase(),
                    };
                    callee = Expr::Member {
                        object: Box::new(callee),
                        property: prop,
                        optional: false,
                    };
                }
                let mut args = Vec::new();
                if self.eat(&Token::LParen) {
                    while *self.peek() != Token::RParen && *self.peek() != Token::Eof {
                        let is_spread = self.eat(&Token::Spread);
                        if let Some(a) = self.parse_assign() {
                            args.push(if is_spread {
                                Expr::Spread(Box::new(a))
                            } else {
                                a
                            });
                        }
                        if !self.eat(&Token::Comma) {
                            break;
                        }
                    }
                    self.eat(&Token::RParen);
                }
                Some(Expr::New {
                    callee: Box::new(callee),
                    args,
                })
            }
            Token::Function => {
                let is_generator = self.eat(&Token::Star);
                let name = if let Token::Ident(_) = self.peek() {
                    if let Token::Ident(n) = self.bump() {
                        Some(n)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let params = self.parse_param_list();
                let body = self.parse_block_stmts();
                Some(Expr::Function {
                    name,
                    params,
                    body,
                    is_async: false,
                    is_generator,
                })
            }
            _ => None,
        }
    }
}

fn token_as_prop_name(tok: Token) -> Option<String> {
    match tok {
        Token::Ident(s) | Token::String(s) => Some(s),
        Token::Number(n) => Some(n.to_string()),
        Token::Var => Some("var".into()),
        Token::Let => Some("let".into()),
        Token::Const => Some("const".into()),
        Token::Function => Some("function".into()),
        Token::Return => Some("return".into()),
        Token::If => Some("if".into()),
        Token::Else => Some("else".into()),
        Token::While => Some("while".into()),
        Token::Do => Some("do".into()),
        Token::For => Some("for".into()),
        Token::In => Some("in".into()),
        Token::Of => Some("of".into()),
        Token::Switch => Some("switch".into()),
        Token::Case => Some("case".into()),
        Token::Default => Some("default".into()),
        Token::Break => Some("break".into()),
        Token::Continue => Some("continue".into()),
        Token::Class => Some("class".into()),
        Token::Extends => Some("extends".into()),
        Token::Static => Some("static".into()),
        Token::Import => Some("import".into()),
        Token::Export => Some("export".into()),
        Token::True => Some("true".into()),
        Token::False => Some("false".into()),
        Token::Null => Some("null".into()),
        Token::Undefined => Some("undefined".into()),
        Token::Typeof => Some("typeof".into()),
        Token::Delete => Some("delete".into()),
        Token::Instanceof => Some("instanceof".into()),
        Token::New => Some("new".into()),
        Token::This => Some("this".into()),
        Token::Try => Some("try".into()),
        Token::Catch => Some("catch".into()),
        Token::Finally => Some("finally".into()),
        Token::Throw => Some("throw".into()),
        Token::Async => Some("async".into()),
        Token::Await => Some("await".into()),
        Token::Yield => Some("yield".into()),
        Token::Void => Some("void".into()),
        _ => None,
    }
}
