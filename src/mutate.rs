//! The ten mutation rules `TWK001`–`TWK010`.
//!
//! A mutation replaces one byte range of a source file. Its span is the node whose lines decide
//! whether a test executed it. A `# !TWK0NN` comment at the end of the line or alone on the line
//! above switches rule `TWK0NN` off for that line.

use std::collections::HashMap;
use std::fmt;

use ruff_python_ast::comparable::ComparableExpr;
use ruff_python_ast::helpers::any_over_expr;
use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::{Visitor, walk_except_handler, walk_expr, walk_pattern, walk_stmt};
use ruff_python_ast::{self as ast, BoolOp, CmpOp, Expr, Operator, Stmt, UnaryOp};
use ruff_python_parser::parse_module;
use ruff_source_file::LineIndex;
use ruff_text_size::{Ranged, TextRange, TextSize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Rule {
    Boundary,
    Equality,
    Logic,
    Fallback,
    Return,
    Arithmetic,
    Call,
    Flag,
    Condition,
    Quantifier,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = *self as u8 + 1;
        write!(f, "TWK{n:03}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mutation {
    pub(crate) rule: Rule,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) replacement: String,
    /// The 1-based line of `start`.
    pub(crate) line: u32,
    /// The 1-based column of `start`, in characters, as Python counts lines.
    pub(crate) column: u32,
    /// The 1-based first and last lines of the node a test must execute.
    pub(crate) span: (u32, u32),
    /// Whether it is in the body of a function or a lambda, which runs only when called.
    pub(crate) in_function: bool,
}

impl Mutation {
    /// The changed text to show, where a change of several lines moves the ones below it.
    pub(crate) fn apply(&self, source: &str) -> String {
        self.with(source, "")
    }

    /// The changed text to run: every other line keeps its number, as code and tests may compare one
    /// with the file.
    pub(crate) fn run(&self, source: &str) -> String {
        let lines = |text: &str| text.matches('\n').count();
        let lost = lines(&source[self.start..self.end]) - lines(&self.replacement);
        // A continued line can stand between any two tokens, but not end the file.
        let mut padding = " \\\n".repeat(lost);
        if lost > 0 && self.end == source.len() {
            padding.push('\n');
        }
        self.with(source, &padding)
    }

    fn with(&self, source: &str, padding: &str) -> String {
        format!(
            "{}{}{padding}{}",
            &source[..self.start],
            self.replacement,
            &source[self.end..]
        )
    }
}

/// Every mutation of `source`, ordered by position and then by rule.
pub(crate) fn mutations(source: &str) -> Result<Vec<Mutation>, String> {
    let parsed = parse_module(source).map_err(|error| {
        let index = LineIndex::from_source_text(source);
        format!(
            "line {}: {}",
            line_of(&index, error.location.start()),
            error.error
        )
    })?;
    let mut finder = Finder {
        source,
        tokens: parsed.tokens(),
        index: LineIndex::from_source_text(source),
        found: Vec::new(),
        quantifiers: !binds_a_quantifier(&parsed.syntax().body),
        loops: Vec::new(),
        steps: Vec::new(),
    };
    finder.visit_body(&parsed.syntax().body);
    let off = suppressed(source, parsed.tokens(), &finder.index);
    let mut found: Vec<Mutation> = finder
        .found
        .into_iter()
        .filter(|mutation| {
            off.get(&mutation.line)
                .is_none_or(|rules| !rules.contains(&mutation.rule))
        })
        .filter(|mutation| source[mutation.start..mutation.end] != mutation.replacement)
        .map(|mutation| separated(source, mutation))
        .collect();
    found.sort_by_key(|mutation| (mutation.start, mutation.rule, mutation.end));
    Ok(found)
}

/// One function of a file, in inclusive line ranges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Function {
    /// With its decorators.
    pub(crate) whole: (u32, u32),
    /// Its statements: an import runs the lines above them.
    pub(crate) body: (u32, u32),
}

/// The functions of `source`, nested ones and methods included; `None` when it is not valid Python.
pub(crate) fn functions(source: &str) -> Option<Vec<Function>> {
    struct Functions(Vec<(TextRange, TextRange)>);
    impl<'a> Visitor<'a> for Functions {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            if let (Stmt::FunctionDef(function), Some(first)) = (stmt, body(stmt).first()) {
                let body = TextRange::new(first.start(), function.end());
                self.0.push((function.range, body));
            }
            walk_stmt(self, stmt);
        }

        fn visit_expr(&mut self, _: &'a Expr) {}
    }
    fn body(stmt: &Stmt) -> &[Stmt] {
        match stmt {
            Stmt::FunctionDef(function) => &function.body,
            _ => &[],
        }
    }
    let parsed = parse_module(source).ok()?;
    let mut found = Functions(Vec::new());
    found.visit_body(&parsed.syntax().body);
    let index = LineIndex::from_source_text(source);
    let lines = |range: TextRange| (line_of(&index, range.start()), line_of(&index, range.end()));
    let function = |(whole, body)| Function {
        whole: lines(whole),
        body: lines(body),
    };
    Some(found.0.into_iter().map(function).collect())
}

/// Keeps the replacement from fusing with its neighbours: `return[1]` must not become `returnNone`,
/// nor `f"{a or {}}"` the escaped braces of `f"{{}}"`.
fn separated(source: &str, mut mutation: Mutation) -> Mutation {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let before = source[..mutation.start].chars().next_back();
    let after = source[mutation.end..].chars().next();
    let first = mutation.replacement.chars().next().or(after);
    let last = mutation.replacement.chars().next_back().or(before);
    if (word(before) && word(first)) || (before, first) == (Some('{'), Some('{')) {
        mutation.replacement.insert(0, ' ');
    }
    if word(after) && word(last) {
        mutation.replacement.push(' ');
    }
    mutation
}

/// The rules each line switches off: a trailing comment for its own line, a comment alone on
/// its line for the next one.
fn suppressed(source: &str, tokens: &Tokens, index: &LineIndex) -> HashMap<u32, Vec<Rule>> {
    let mut off: HashMap<u32, Vec<Rule>> = HashMap::new();
    for token in tokens
        .iter()
        .filter(|token| token.kind() == TokenKind::Comment)
    {
        let line = line_of(index, token.start());
        let line_start = index.line_start(line_number(line), source);
        let alone = source[line_start.to_usize()..token.start().to_usize()]
            .trim_start_matches('\u{feff}')
            .trim()
            .is_empty();
        let target = if alone { line + 1 } else { line };
        for comment in source[token.range()].split('#') {
            for word in comment.split(|c: char| c.is_whitespace() || c == ',') {
                let Some(code) = word.strip_prefix('!') else {
                    continue;
                };
                let (code, reason) = match code.split_once([':', ';', '(']) {
                    Some((code, _)) => (code, true),
                    None => (code, false),
                };
                if let Some(rule) = Rule::from_code(code) {
                    off.entry(target).or_default().push(rule);
                    if reason {
                        break;
                    }
                }
            }
        }
    }
    off
}

impl Rule {
    const ALL: [Rule; 10] = [
        Rule::Boundary,
        Rule::Equality,
        Rule::Logic,
        Rule::Fallback,
        Rule::Return,
        Rule::Arithmetic,
        Rule::Call,
        Rule::Flag,
        Rule::Condition,
        Rule::Quantifier,
    ];

    fn from_code(code: &str) -> Option<Rule> {
        Rule::ALL.into_iter().find(|rule| rule.to_string() == code)
    }
}

fn line_of(index: &LineIndex, offset: TextSize) -> u32 {
    u32::try_from(index.line_index(offset).get()).unwrap_or(u32::MAX)
}

fn line_number(line: u32) -> ruff_source_file::OneIndexed {
    ruff_source_file::OneIndexed::from_zero_indexed(line as usize - 1)
}

struct Finder<'a> {
    source: &'a str,
    tokens: &'a Tokens,
    index: LineIndex,
    found: Vec<Mutation>,
    /// Whether `any` and `all` are the built-in functions in this file.
    quantifiers: bool,
    /// The conditions of the `while` loops around the statement, in its own function.
    loops: Vec<&'a Expr>,
    /// The values the statement assigns to a variable in one of `loops`.
    steps: Vec<TextRange>,
}

/// Whether anything in the file binds the name `any` or `all`, or may do so by `import *`.
fn binds_a_quantifier(body: &[Stmt]) -> bool {
    struct Binds(bool);
    impl Binds {
        fn name(&mut self, name: &str) {
            self.0 |= matches!(name, "any" | "all");
        }
    }
    impl<'a> Visitor<'a> for Binds {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            match stmt {
                Stmt::FunctionDef(node) => self.name(&node.name),
                Stmt::ClassDef(node) => self.name(&node.name),
                _ => {}
            }
            walk_stmt(self, stmt);
        }

        fn visit_annotation(&mut self, _: &'a Expr) {}

        fn visit_expr(&mut self, expr: &'a Expr) {
            if let Expr::Name(name) = expr
                && !name.ctx.is_load()
            {
                self.name(&name.id);
            }
            walk_expr(self, expr);
        }

        fn visit_parameter(&mut self, parameter: &'a ast::Parameter) {
            self.name(&parameter.name);
        }

        fn visit_alias(&mut self, alias: &'a ast::Alias) {
            let name = alias.asname.as_ref().unwrap_or(&alias.name).as_str();
            self.0 |= name == "*";
            self.name(name.split('.').next().unwrap_or(name));
        }

        fn visit_except_handler(&mut self, handler: &'a ast::ExceptHandler) {
            let ast::ExceptHandler::ExceptHandler(node) = handler;
            self.name(node.name.as_deref().unwrap_or_default());
            walk_except_handler(self, handler);
        }

        fn visit_type_param(&mut self, parameter: &'a ast::TypeParam) {
            self.name(parameter.name());
        }

        fn visit_pattern(&mut self, pattern: &'a ast::Pattern) {
            let name = match pattern {
                ast::Pattern::MatchAs(node) => &node.name,
                ast::Pattern::MatchStar(node) => &node.name,
                ast::Pattern::MatchMapping(node) => &node.rest,
                _ => &None,
            };
            self.name(name.as_deref().unwrap_or_default());
            walk_pattern(self, pattern);
        }
    }
    let mut binds = Binds(false);
    binds.visit_body(body);
    binds.0
}

impl Finder<'_> {
    fn push(&mut self, rule: Rule, range: TextRange, replacement: &str, node: TextRange) {
        self.found.push(Mutation {
            rule,
            start: range.start().to_usize(),
            end: range.end().to_usize(),
            replacement: replacement.to_owned(),
            line: line_of(&self.index, range.start()),
            column: u32::try_from(
                self.index
                    .line_column(range.start(), self.source)
                    .column
                    .get(),
            )
            .unwrap_or(u32::MAX),
            span: (
                line_of(&self.index, node.start()),
                line_of(&self.index, node.end()),
            ),
            in_function: false,
        });
    }

    fn mark_body(&mut self, first: usize, body: TextSize) {
        for mutation in &mut self.found[first..] {
            mutation.in_function |= mutation.start >= body.to_usize();
        }
    }

    fn operator(&self, left: TextSize, right: TextSize) -> Option<TextRange> {
        let mut inside = self
            .tokens
            .in_range(TextRange::new(left, right))
            .iter()
            .filter(|token| {
                !token.kind().is_trivia()
                    && !matches!(token.kind(), TokenKind::Lpar | TokenKind::Rpar)
            });
        let first = inside.next()?.range();
        let last = inside.next_back().map_or(first, Ranged::range);
        Some(first.cover(last))
    }

    fn next_token(&self, offset: TextSize) -> TextSize {
        self.tokens
            .after(offset)
            .iter()
            .find(|token| !token.kind().is_trivia())
            .map_or(offset, Ranged::start)
    }

    fn bool_op(&mut self, node: &ast::ExprBoolOp) {
        for pair in node.values.windows(2) {
            if let Some(op) = self.operator(pair[0].end(), pair[1].start()) {
                if node.op == BoolOp::Or && pair[0].start() == node.values[0].start() {
                    let to = self.next_token(op.end());
                    self.push(
                        Rule::Fallback,
                        TextRange::new(node.start(), to),
                        "",
                        node.range,
                    );
                }
                let flipped = if node.op == BoolOp::Or { "and" } else { "or" };
                self.push(Rule::Logic, op, flipped, node.range);
            }
        }
    }

    fn compare(&mut self, node: &ast::ExprCompare) {
        for (op, pair) in node.ops.iter().zip(node.operands.windows(2)) {
            let (rule, flipped) = match op {
                CmpOp::Lt => (Rule::Boundary, "<="),
                CmpOp::LtE => (Rule::Boundary, "<"),
                CmpOp::Gt => (Rule::Boundary, ">="),
                CmpOp::GtE => (Rule::Boundary, ">"),
                CmpOp::Eq => (Rule::Equality, "!="),
                CmpOp::NotEq => (Rule::Equality, "=="),
                CmpOp::Is => (Rule::Equality, "is not"),
                CmpOp::IsNot => (Rule::Equality, "is"),
                CmpOp::In => (Rule::Equality, "not in"),
                CmpOp::NotIn => (Rule::Equality, "in"),
            };
            if let Some(range) = self.operator(pair[0].end(), pair[1].start()) {
                self.push(rule, range, flipped, node.range);
            }
        }
    }

    fn bin_op(&mut self, node: &ast::ExprBinOp) {
        let flipped = match node.op {
            Operator::Add => "-",
            Operator::Sub => "+",
            Operator::Mult => "/",
            Operator::Div => "*",
            _ => return,
        };
        let step = || {
            self.steps
                .iter()
                .any(|value| value.contains_range(node.range))
        };
        if matches!(node.op, Operator::Add | Operator::Sub) && step() {
            return;
        }
        if let Some(range) = self.operator(node.left.end(), node.right.start()) {
            self.push(Rule::Arithmetic, range, flipped, node.range);
        }
    }

    /// Whether `target` is, or unpacks into, a variable in the condition of a `while` loop around it.
    fn controls_a_loop(&self, target: &Expr) -> bool {
        if let Some(parts) = parts(target) {
            return parts.iter().any(|part| self.controls_a_loop(part));
        }
        if let Expr::Starred(node) = target {
            return self.controls_a_loop(&node.value);
        }
        let target = ComparableExpr::from(target);
        let holds = |test: &&Expr| any_over_expr(test, |part| ComparableExpr::from(part) == target);
        self.loops.iter().any(holds)
    }

    // Running backwards, such a variable hangs the tests and can fill the memory.
    fn assigned(&mut self, target: &Expr, value: &Expr) {
        match (parts(target), parts(value)) {
            (Some(targets), Some(values)) if targets.len() == values.len() => {
                for (target, value) in targets.iter().zip(values) {
                    self.assigned(target, value);
                }
            }
            _ if self.controls_a_loop(target) => self.steps.push(value.range()),
            _ => {}
        }
    }

    /// Not `*=` and `/=`: the public corpus has too few to tell whether they are worth a run.
    fn augmented(&mut self, node: &ast::StmtAugAssign) {
        if self.controls_a_loop(&node.target) {
            self.steps.push(node.value.range());
            return;
        }
        let flipped = match node.op {
            Operator::Add => "-=",
            Operator::Sub => "+=",
            _ => return,
        };
        if let Some(range) = self.operator(node.target.end(), node.value.start()) {
            self.push(Rule::Arithmetic, range, flipped, node.range);
        }
    }

    fn condition(&mut self, test: &Expr) {
        let plain = matches!(
            test,
            Expr::Name(_) | Expr::Attribute(_) | Expr::Call(_) | Expr::Subscript(_)
        );
        let for_type_checkers = match test {
            Expr::Name(name) => name.id.as_str() == "TYPE_CHECKING",
            Expr::Attribute(attribute) => attribute.attr.as_str() == "TYPE_CHECKING",
            _ => false,
        };
        if plain && !for_type_checkers {
            let negated = format!("not {}", &self.source[test.range()]);
            self.push(Rule::Condition, test.range(), &negated, test.range());
        }
    }

    fn quantifier(&mut self, call: &ast::ExprCall) {
        let Expr::Name(name) = call.func.as_ref() else {
            return;
        };
        let other = match name.id.as_str() {
            "any" => "all",
            "all" => "any",
            _ => return,
        };
        let one = call.arguments.keywords.is_empty()
            && matches!(&*call.arguments.args, [only] if !only.is_starred_expr());
        if one && self.quantifiers {
            self.push(Rule::Quantifier, name.range, other, call.range());
        }
    }

    fn flags(&mut self, call: &ast::ExprCall) {
        for argument in call.arguments.iter_source_order() {
            if let Expr::BooleanLiteral(flag) = argument.value() {
                let flipped = if flag.value { "False" } else { "True" };
                self.push(Rule::Flag, flag.range, flipped, call.range());
            }
        }
    }
}

/// The elements of a tuple or a list display.
fn parts(expr: &Expr) -> Option<&[Expr]> {
    match expr {
        Expr::Tuple(node) => Some(&node.elts),
        Expr::List(node) => Some(&node.elts),
        _ => None,
    }
}

fn is_logging(call: &ast::ExprCall) -> bool {
    let Expr::Attribute(attribute) = call.func.as_ref() else {
        return false;
    };
    let named_logger = |name: &str| {
        matches!(
            name.trim_start_matches('_').to_lowercase().as_str(),
            "logging" | "log" | "logger"
        )
    };
    let logger = match attribute.value.as_ref() {
        Expr::Name(owner) => named_logger(&owner.id),
        Expr::Attribute(owner) => named_logger(&owner.attr),
        Expr::Call(factory) => match factory.func.as_ref() {
            Expr::Name(name) => name.id.as_str() == "getLogger",
            Expr::Attribute(name) => name.attr.as_str() == "getLogger",
            _ => false,
        },
        _ => false,
    };
    logger
        && matches!(
            attribute.attr.as_str(),
            "debug" | "info" | "warning" | "error" | "exception" | "critical" | "log"
        )
}

fn is_false_zero_or_empty_dict(value: &Expr) -> bool {
    // A caller that only tests its truth cannot tell it from `None`. Other empty values stay in the
    // rule: on the public corpus the tests noticed every changed `""` and `()`.
    match value {
        Expr::BooleanLiteral(literal) => !literal.value,
        Expr::NumberLiteral(literal) => literal.value == ast::Number::Int(ast::Int::ZERO),
        Expr::Dict(dict) => dict.is_empty(),
        _ => false,
    }
}

impl<'a> Visitor<'a> for Finder<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let first = self.found.len();
        self.steps.clear();
        match stmt {
            Stmt::Return(ast::StmtReturn {
                value: Some(value),
                range,
                ..
            }) if !is_false_zero_or_empty_dict(value) => {
                self.push(Rule::Return, value.range(), "None", *range);
            }
            Stmt::Expr(ast::StmtExpr { value, range, .. }) => {
                let call = match value.as_ref() {
                    Expr::Await(awaited) => awaited.value.as_call_expr(),
                    other => other.as_call_expr(),
                };
                if call.is_some_and(|call| !is_logging(call)) {
                    self.push(Rule::Call, *range, "pass", *range);
                }
            }
            Stmt::If(node) => {
                self.condition(&node.test);
                for clause in &node.elif_else_clauses {
                    if let Some(test) = &clause.test {
                        self.condition(test);
                    }
                }
            }
            Stmt::Assign(node) => {
                for target in &node.targets {
                    self.assigned(target, &node.value);
                }
            }
            Stmt::AnnAssign(node) => {
                if let Some(value) = &node.value {
                    self.assigned(&node.target, value);
                }
            }
            Stmt::AugAssign(node) => self.augmented(node),
            _ => {}
        }
        match stmt {
            Stmt::While(node) => {
                self.loops.push(&node.test);
                self.visit_expr(&node.test);
                self.visit_body(&node.body);
                self.loops.pop();
                self.visit_body(&node.orelse);
            }
            Stmt::FunctionDef(function) => {
                let outer = std::mem::take(&mut self.loops);
                walk_stmt(self, stmt);
                self.loops = outer;
                if let Some(body) = function.body.first() {
                    self.mark_body(first, body.start());
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_annotation(&mut self, _: &'a Expr) {}

    fn visit_expr(&mut self, expr: &'a Expr) {
        let first = self.found.len();
        match expr {
            Expr::BoolOp(node) => self.bool_op(node),
            Expr::Compare(node) => self.compare(node),
            Expr::BinOp(node) => self.bin_op(node),
            Expr::Named(node) => self.assigned(&node.target, &node.value),
            Expr::Call(node) if !is_logging(node) => {
                self.quantifier(node);
                self.flags(node);
            }
            Expr::UnaryOp(node) if node.op == UnaryOp::Not => {
                let to = self.next_token(node.start() + TextSize::from(3));
                self.push(
                    Rule::Logic,
                    TextRange::new(node.start(), to),
                    "",
                    node.range,
                );
            }
            _ => {}
        }
        walk_expr(self, expr);
        if let Expr::Lambda(lambda) = expr {
            self.mark_body(first, lambda.body.start());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mutants(source: &str) -> Vec<String> {
        mutations(source)
            .expect("the source parses")
            .iter()
            .map(|mutation| format!("{} {}", mutation.rule, mutation.apply(source).trim_end()))
            .collect()
    }

    #[test]
    fn a_quantifier_becomes_the_other_one() {
        let swapped = |source: &str| -> Vec<String> {
            let of = |mutant: &String| mutant.starts_with("TWK010 ");
            mutants(source).into_iter().filter(of).collect()
        };
        assert_eq!(swapped("x = any(a)\n"), ["TWK010 x = all(a)"]);
        assert_eq!(
            swapped("x = all(i for i in a)\n"),
            ["TWK010 x = any(i for i in a)"]
        );
        for untouched in [
            "x = any(*a)\n",
            "x = any(a, b)\n",
            "x = any(a, key=b)\n",
            "x = np.any(a)\n",
            "x = any\n",
            "x = any(a)  # !TWK010\n",
            "import m as any\nx = any(a)\n",
            "from m import all\nx = any(a)\n",
            "any = m.any\nx = any(a)\n",
            "def all(): pass\nx = any(a)\n",
            "class any: pass\nx = any(a)\n",
            "def f(all):\n    x = any(a)\n",
            "def f(a, any): return any(a)\n",
            "def f(a): return any(a)\nall = bool\n",
            "from m import *\nx = any(a)\n",
            "import all.support\nx = any(a)\n",
            "try: pass\nexcept E as all: x = any(a)\n",
            "def f[all](a): return any(a)\n",
            "match m:\n    case all: x = any(a)\n",
            "match m:\n    case [*all]: x = any(a)\n",
            "match m:\n    case {**all}: x = any(a)\n",
            "match m:\n    case {'k': [all]}: x = any(a)\n",
        ] {
            assert_eq!(swapped(untouched), [""; 0], "{untouched}");
        }
        let several = mutations("x = any(\n    a\n)\n").expect("parses");
        assert_eq!(several[0].span, (1, 3), "any line of the call executes it");
    }

    #[test]
    fn functions_span_their_decorators_and_bodies() {
        let source = "x = 1\n\n\n@once\n@twice\ndef f():\n    def g():\n        return 1\n    return g\n\n\n\
                      class C:\n    async def h(self): pass\n";
        let function = |whole, body| Function { whole, body };
        assert_eq!(
            functions(source).expect("parses"),
            [
                function((4, 9), (7, 9)),
                function((7, 8), (8, 8)),
                function((13, 13), (13, 13))
            ]
        );
        assert!(functions("def f(:\n").is_none());
        let deep = format!("def f(x: {}a): pass\n", "a | ".repeat(3000));
        assert_eq!(
            functions(&deep).expect("parses"),
            [function((1, 1), (1, 1))]
        );
    }

    #[test]
    fn rule_codes_follow_the_table() {
        assert_eq!(Rule::Boundary.to_string(), "TWK001");
        assert_eq!(Rule::Call.to_string(), "TWK007");
        assert_eq!(Rule::Flag.to_string(), "TWK008");
        assert_eq!(Rule::Condition.to_string(), "TWK009");
    }

    #[test]
    fn a_chained_or_gives_one_fallback_and_one_logic_mutation_per_operator() {
        assert_eq!(
            mutants("x = a or b or c\n"),
            [
                "TWK004 x = b or c",
                "TWK003 x = a and b or c",
                "TWK003 x = a or b and c"
            ]
        );
    }

    #[test]
    fn a_mixed_and_or_drops_the_whole_first_operand() {
        assert_eq!(
            mutants("x = a and b or c\n"),
            [
                "TWK004 x = c",
                "TWK003 x = a or b or c",
                "TWK003 x = a and b and c"
            ]
        );
    }

    #[test]
    fn a_chained_comparison_mutates_each_operator() {
        assert_eq!(
            mutants("x = a < b <= c\n"),
            ["TWK001 x = a <= b <= c", "TWK001 x = a < b < c"]
        );
        assert_eq!(
            mutants("x = a > b >= c\n"),
            ["TWK001 x = a >= b >= c", "TWK001 x = a > b > c"]
        );
    }

    #[test]
    fn equality_identity_and_membership_flip() {
        assert_eq!(
            mutants("x = a == b != c\n"),
            ["TWK002 x = a != b != c", "TWK002 x = a == b == c"]
        );
        assert_eq!(
            mutants("x = a is b\ny = a is not b\n"),
            [
                "TWK002 x = a is not b\ny = a is not b",
                "TWK002 x = a is b\ny = a is b"
            ]
        );
        assert_eq!(
            mutants("x = a in b\ny = a not in b\n"),
            [
                "TWK002 x = a not in b\ny = a not in b",
                "TWK002 x = a in b\ny = a in b"
            ]
        );
    }

    #[test]
    fn not_is_removed_but_never_added() {
        assert_eq!(mutants("x = not a\n"), ["TWK003 x = a"]);
        assert_eq!(mutants("x = not(a)\n"), ["TWK003 x = (a)"]);
        assert!(mutants("x = -a\ny = ~a\nz = +a\n").is_empty());
    }

    #[test]
    fn return_becomes_none_unless_it_already_is() {
        assert_eq!(
            mutants("def f():\n    return a\n"),
            ["TWK005 def f():\n    return None"]
        );
        assert!(mutants("def f():\n    return None\n").is_empty());
        assert_eq!(
            mutants("def f():\n    return[1, 2]\n"),
            ["TWK005 def f():\n    return None"]
        );
        assert!(mutants("def f():\n    return\n").is_empty());
    }

    #[test]
    fn a_returned_false_zero_or_empty_dict_stays() {
        for value in ["False", "(False)", "0", "0x0", "{}"] {
            assert!(
                mutants(&format!("def f():\n    return {value}\n")).is_empty(),
                "{value}"
            );
        }
        for value in [
            "True", "1", "0.0", "\"\"", "()", "[]", "{1: 2}", "{*()}", "dict()",
        ] {
            assert_eq!(
                mutants(&format!("def f():\n    return {value}\n")),
                ["TWK005 def f():\n    return None"],
                "{value}"
            );
        }
        assert!(
            mutants("def f():\n    return a or False\n")
                .contains(&"TWK005 def f():\n    return None".to_string())
        );
    }

    #[test]
    fn a_counter_in_the_condition_of_its_while_loop_stays() {
        let swapped = |source: &str| -> Vec<u32> {
            let found = mutations(source).expect("the source parses");
            let arithmetic = found
                .iter()
                .filter(|mutation| mutation.rule == Rule::Arithmetic);
            arithmetic.map(|mutation| mutation.line).collect()
        };
        for untouched in [
            "while i < n:\n    i += 1\n",
            "while self.i < n:\n    self.i += 1\n",
            "while a[i] > 0:\n    a[i] -= 1\n",
            "while i < n:\n    for x in y:\n        if x:\n            i += 1\n",
            "while i < n:\n    while True:\n        i += 1\n",
            "while i < n:\n    def f(): ...\n    i += 1\n",
        ] {
            assert!(swapped(untouched).is_empty(), "{untouched}");
        }
        for (source, line) in [
            ("while i < n:\n    j += 1\n", 2),
            ("while self.i < n:\n    other.i += 1\n", 2),
            ("while i < n:\n    f = i\nelse:\n    i += 1\n", 4),
            ("while i < n:\n    f = i\ni += 1\n", 3),
            ("while i < n:\n    def f(i):\n        i += 1\n", 3),
            ("for i in n:\n    i += 1\n", 2),
        ] {
            assert_eq!(swapped(source), [line], "{source}");
        }
    }

    #[test]
    fn plus_and_minus_in_the_next_value_of_a_while_loop_variable_stay() {
        let swapped = |source: &str| -> Vec<(u32, u32)> {
            let found = mutations(source).expect("the source parses");
            let arithmetic = found
                .iter()
                .filter(|mutation| mutation.rule == Rule::Arithmetic);
            arithmetic
                .map(|mutation| (mutation.line, mutation.column))
                .collect()
        };
        for untouched in [
            "while i < n:\n    i = i + 1\n",
            "while i < n:\n    i: int = i + 1\n",
            "while low < high:\n    high = middle - 1\n",
            "while self.i < n:\n    self.i = self.i + 1\n",
            "while i >= 0:\n    i = s.find(x, i + 1)\n",
            "while i < n:\n    j = i = i + 1\n",
            "while b < n:\n    a, b = b, a + b\n",
            "while b < n:\n    [a, *b] = f(a + b)\n",
            "while b:\n    a, *b = 1, 2, k + 1\n",
            "while i < n:\n    i += k - 1\n",
            "while i < n:\n    f(i := i + 1)\n",
            "while (i := s.find(x, i + 1)) >= 0:\n    f(i)\n",
        ] {
            assert!(swapped(untouched).is_empty(), "{untouched}");
        }
        for (source, places) in [
            ("while i < n:\n    j = i + 1\n", [(2, 11)].as_slice()),
            ("while i < n:\n    j, k = i + 1, 2\n", &[(2, 14)]),
            ("while i < n:\n    a[i] = b + 1\n", &[(2, 14)]),
            ("while a < n:\n    a, b = b, a + b\n", &[(2, 17)]),
            (
                "while a < n:\n    [a, (b, c)] = i + 1, (i - 1, i + 2)\n",
                &[(2, 29), (2, 36)],
            ),
            ("while a[i + 1]:\n    a[i + 1] = 2\n", &[(1, 11), (2, 9)]),
            ("while i < n:\n    i = i * 2 + k / 2\n", &[(2, 11), (2, 19)]),
            ("while i < n:\n    f(j := i + 1)\n", &[(2, 14)]),
            ("while i < n:\n    i: a + b\n    f(a - b)\n", &[(3, 9)]),
            ("while i < n:\n    f()\nelse:\n    i = i + 1\n", &[(4, 11)]),
            ("while i < n:\n    f()\ni = i + 1\n", &[(3, 7)]),
            (
                "while i < n:\n    def f(i):\n        i = i + 1\n",
                &[(3, 15)],
            ),
            ("for i in n:\n    i = i + 1\n", &[(2, 11)]),
        ] {
            assert_eq!(swapped(source), places, "{source}");
        }
    }

    #[test]
    fn the_condition_the_body_and_the_else_of_a_while_loop_are_searched() {
        assert_eq!(
            mutants("while a < b:\n    f()\nelse:\n    g()\n"),
            [
                "TWK001 while a <= b:\n    f()\nelse:\n    g()",
                "TWK007 while a < b:\n    pass\nelse:\n    g()",
                "TWK007 while a < b:\n    f()\nelse:\n    pass"
            ]
        );
    }

    #[test]
    fn arithmetic_swaps_and_so_do_augmented_plus_and_minus() {
        assert_eq!(
            mutants("x = a + b - c * d / e\n"),
            [
                "TWK006 x = a - b - c * d / e",
                "TWK006 x = a + b + c * d / e",
                "TWK006 x = a + b - c / d / e",
                "TWK006 x = a + b - c * d * e"
            ]
        );
        assert_eq!(mutants("x += 1\n"), ["TWK006 x -= 1"]);
        assert_eq!(
            mutants("a[i + 1].b -= (\n    2\n)\n"),
            [
                "TWK006 a[i - 1].b -= (\n    2\n)",
                "TWK006 a[i + 1].b += (\n    2\n)"
            ]
        );
        let several = mutations("x += (\n    2\n)\n").expect("parses");
        assert_eq!(several[0].span, (1, 3), "any line of it executes it");
        for untouched in [
            "x *= 2\nx /= 2\nx //= 2\nx |= 2\n",
            "x += 1  # !TWK006\n",
            "x = a % b // c ** d\n",
        ] {
            assert!(mutants(untouched).is_empty(), "{untouched}");
        }
    }

    #[test]
    fn a_call_statement_becomes_pass_including_await_and_several_lines() {
        assert_eq!(mutants("save()\n"), ["TWK007 pass"]);
        assert_eq!(
            mutants("async def f():\n    await save()\n"),
            ["TWK007 async def f():\n    pass"]
        );
        let several = mutations("save(\n    a,\n    b,\n)\nx = 1\n").expect("parses");
        assert_eq!(several.len(), 1);
        assert_eq!(several[0].span, (1, 4));
        assert_eq!(
            several[0].apply("save(\n    a,\n    b,\n)\nx = 1\n"),
            "pass\nx = 1\n"
        );
    }

    #[test]
    fn the_text_to_run_keeps_the_number_of_every_line() {
        for (source, rule, text) in [
            (
                "f(\n  1,\n)\nx = 2\n",
                Rule::Call,
                "pass \\\n \\\n\nx = 2\n",
            ),
            ("f(\n)  # why\n", Rule::Call, "pass \\\n  # why\n"),
            ("f(\n); g()\n", Rule::Call, "pass \\\n; g()\n"),
            ("f(\n)", Rule::Call, "pass \\\n\n"),
            (
                "x = (\n  a\n  or b\n)\n",
                Rule::Fallback,
                "x = (\n   \\\nb\n)\n",
            ),
            ("f(a)\n", Rule::Call, "pass\n"),
        ] {
            let found = mutations(source).expect("parses");
            let mutation = found.iter().find(|found| found.rule == rule).expect(source);
            assert_eq!(mutation.run(source), text);
            assert!(parse_module(text).is_ok(), "{text}");
        }
    }

    #[test]
    fn logging_calls_are_never_removed() {
        for call in [
            "logger.error(\"failed\", exc_info=True)",
            "logging.info(1)",
            "LOG.warning(1)",
            "_logger.exception(1)",
            "Logger.log(10, 1)",
            "_LOG.critical(1)",
            "log.debug(1)",
            "logging.getLogger(__name__).info(1)",
            "getLogger(\"x\").warning(1)",
            "self.logger.info(1)",
            "self._log.error(1)",
            "cls.LOGGER.debug(1)",
            "app.log.critical(1)",
        ] {
            assert!(mutants(&format!("{call}\n")).is_empty(), "{call}");
        }
        assert_eq!(mutants("logger.flush()\n"), ["TWK007 pass"]);
        assert_eq!(mutants("audit.error(1)\n"), ["TWK007 pass"]);
        assert_eq!(mutants("self.audit.error(1)\n"), ["TWK007 pass"]);
        assert_eq!(mutants("make_logger().info(1)\n"), ["TWK007 pass"]);
        assert_eq!(mutants("self.logger.flush()\n"), ["TWK007 pass"]);
    }

    #[test]
    fn a_parenthesised_operand_keeps_the_file_valid() {
        assert_eq!(
            mutants("x = (a) or (b)\n"),
            ["TWK004 x = (b)", "TWK003 x = (a) and (b)"]
        );
        assert_eq!(
            mutants("x = (a\n     >=\n     b)\n"),
            ["TWK001 x = (a\n     >\n     b)"]
        );
    }

    #[test]
    fn a_brace_in_an_f_string_never_becomes_an_escaped_one() {
        assert!(mutants("x = f\"{a or {k: 1}}\"\n").contains(&"TWK004 x = f\"{ {k: 1}}\"".into()));
        assert!(mutants("x = f\"{not {k}!r}\"\n").contains(&"TWK003 x = f\"{ {k}!r}\"".into()));
    }

    #[test]
    fn a_multi_line_expression_spans_all_its_lines() {
        let found = mutations("x = (a\n     >=\n     b)\n").expect("parses");
        assert_eq!(found[0].line, 2);
        assert_eq!(found[0].span, (1, 3));
    }

    #[test]
    fn a_suppression_comment_switches_off_one_rule_on_one_line() {
        let source = "x = a >= b or c  # !TWK001\n# !TWK004 !TWK003\ny = a >= b or c\nz = a >= b\n";
        let found: Vec<String> = mutations(source)
            .expect("parses")
            .iter()
            .map(|mutation| format!("{}:{}", mutation.line, mutation.rule))
            .collect();
        assert_eq!(found, ["1:TWK004", "1:TWK003", "3:TWK001", "4:TWK001"]);
        assert!(mutants("\u{feff}# !TWK005\ndef f(): return 1\n").is_empty());
        assert!(mutants("x = a or b  # !TWK003, !TWK004\n").is_empty());
        let rules = |source: &str| -> Vec<Rule> {
            let found = mutations(source).expect("parses");
            found.iter().map(|found| found.rule).collect()
        };
        for reason in [
            ": zero is fine",
            ":zero",
            "; zero",
            ": unlike !TWK003, zero is fine",
            ": zero !TWK003:",
            " - zero",
            "(zero)",
        ] {
            let source = format!("x = a or b  # !TWK004{reason}\n");
            assert_eq!(rules(&source), [Rule::Logic], "{reason}");
        }
        for other in [
            "`!TWK004`",
            "TWK004",
            "!TWK0041",
            "!TWK004x",
            "!TWK004_old",
            "!TWK004/1",
            "!TWK004-1",
        ] {
            let source = format!("x = a or b  # {other}\n");
            assert_eq!(rules(&source), [Rule::Fallback, Rule::Logic], "{other}");
        }
    }

    #[test]
    fn every_mutation_parses_and_differs_from_the_original() {
        let source = include_str!("../tests/fixtures/rules.py");
        let found = mutations(source).expect("the rules fixture parses");
        assert!(found.len() > 20, "{}", found.len());
        for mutation in &found {
            let mutated = mutation.apply(source);
            assert_ne!(mutated, source, "{mutation:?}");
            assert!(
                ruff_python_parser::parse_module(&mutated).is_ok(),
                "{mutation:?}"
            );
        }
        let mut sorted = found.clone();
        sorted.sort_by_key(|mutation| (mutation.start, mutation.rule));
        assert_eq!(sorted, found);
    }

    #[test]
    fn a_true_or_false_argument_flips() {
        assert_eq!(
            mutants("x = f(True, a, k=False)\n"),
            [
                "TWK008 x = f(False, a, k=False)",
                "TWK008 x = f(True, a, k=True)"
            ]
        );
        assert_eq!(
            mutants("x = f(g(True))\n"),
            ["TWK008 x = f(g(False))"],
            "an argument belongs to the innermost call"
        );
    }

    #[test]
    fn true_and_false_outside_arguments_stay() {
        for source in [
            "x = True\n",
            "def f(a=True): ...\n",
            "x = f([True], a or False)[True]\n",
            "class A(B, frozen=True): ...\n",
            "def f(a: g(True)): ...\n",
        ] {
            let flipped: Vec<String> = mutants(source)
                .into_iter()
                .filter(|mutant| mutant.starts_with("TWK008"))
                .collect();
            assert!(flipped.is_empty(), "{flipped:?}");
        }
    }

    #[test]
    fn a_flag_of_a_logging_call_stays() {
        assert!(mutants("logger.error(1, exc_info=True)\n").is_empty());
    }

    #[test]
    fn a_flag_is_executed_with_any_line_of_its_call() {
        let found = mutations("x = f(\n    1,\n    k=True,\n)\n").expect("parses");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].span), (3, (1, 4)));
    }

    #[test]
    fn a_comment_switches_the_flag_rule_off() {
        assert!(mutants("x = f(True)  # !TWK008\n").is_empty());
    }

    #[test]
    fn a_plain_condition_is_negated() {
        let source = "if ok: ...\nelif a.b: ...\nelif f(1): ...\nelif d[0]: ...\nelif NO_TYPE_CHECKING: ...\n";
        let negated = ["ok", "a.b", "f(1)", "d[0]", "NO_TYPE_CHECKING"].map(|condition| {
            let text = source.replace(condition, &format!("not {condition}"));
            format!("TWK009 {}", text.trim_end())
        });
        assert_eq!(mutants(source), negated);
    }

    #[test]
    fn a_condition_another_rule_changes_and_one_for_type_checkers_stay() {
        for source in [
            "if a > b: ...\n",
            "if a is None: ...\n",
            "if a and b: ...\n",
            "if not a: ...\n",
            "if TYPE_CHECKING: ...\n",
            "if typing.TYPE_CHECKING: ...\n",
            "if (TYPE_CHECKING): ...\n",
            "while a: ...\n",
            "x = 1 if a else 2\n",
        ] {
            let negated: Vec<String> = mutants(source)
                .into_iter()
                .filter(|mutant| mutant.starts_with("TWK009"))
                .collect();
            assert!(negated.is_empty(), "{negated:?}");
        }
    }

    #[test]
    fn the_rules_fixture_snapshot() {
        let source = include_str!("../tests/fixtures/rules.py");
        let lines: Vec<&str> = source.lines().collect();
        let rendered: Vec<String> = mutations(source)
            .expect("the rules fixture parses")
            .iter()
            .map(|mutation| {
                let mutated = mutation.apply(source);
                let index = mutation.line as usize - 1;
                format!(
                    "{}:{} {} -> {}",
                    mutation.line,
                    mutation.rule,
                    lines[index].trim(),
                    mutated.lines().nth(index).unwrap_or_default().trim()
                )
            })
            .collect();
        insta::assert_snapshot!(rendered.join("\n"));
    }

    #[test]
    fn line_column_and_rule_tell_every_mutation_of_a_file_apart() {
        for source in [
            include_str!("../tests/fixtures/rules.py"),
            include_str!("../tests/fixtures/shop/src/shop/cart.py"),
            include_str!("../tests/fixtures/shop/src/shop/config.py"),
            include_str!("../tests/fixtures/shop/src/shop/tax.py"),
            "x = (a or b) or c\ny = not not a\nz = 'é' < b\n",
        ] {
            let found = mutations(source).expect("parses");
            let keys: std::collections::BTreeSet<_> = found
                .iter()
                .map(|mutation| (mutation.line, mutation.column, mutation.rule))
                .collect();
            assert_eq!(keys.len(), found.len(), "{source}");
        }
        let tax_source = "def tax(total):\n    return total * 20 / 100\n";
        let tax = mutations(tax_source).expect("parses");
        let columns: Vec<u32> = tax
            .iter()
            .filter(|mutation| mutation.rule == Rule::Arithmetic)
            .map(|mutation| mutation.column)
            .collect();
        assert_eq!(columns, [18, 23]);
        let carriage = "def f(a):\r    return a + 1\r";
        let found: Vec<u32> = mutations(carriage)
            .expect("parses")
            .iter()
            .map(|mutation| mutation.column)
            .collect();
        assert_eq!(found, [12, 14], "a lone carriage return ends a line");
        let wide = "z = 'é' < b\n";
        let boundary = mutations(wide).expect("parses").remove(0);
        assert_eq!(boundary.column, 9, "columns count characters, not bytes");
    }
}
