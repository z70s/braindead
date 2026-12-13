//! Luau facts from the recovered syntax tree. Nothing in a game is executed.
use full_moon::{
    LuaVersion,
    ast::{
        Block, Call, Expression, Field, FunctionArgs, FunctionBody, FunctionCall, Index, LastStmt,
        Parameter, Prefix, Stmt, Suffix, Var, VarExpression,
    },
    node::Node,
    tokenizer::{TokenReference, TokenType},
    visitors::Visitor,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Facts {
    pub symbols: Vec<Symbol>,
    pub requires: Vec<Require>,
    pub remotes: Vec<Remote>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Require {
    pub expr: String,
    pub line: usize,
    pub dynamic: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Remote {
    pub name: String,
    pub class: String,
    pub action: String,
    pub line: usize,
    pub dynamic: bool,
}

fn line(node: &impl Node) -> usize {
    node.start_position().map_or(1, |p| p.line().max(1))
}

fn name(t: &TokenReference) -> String {
    // Excludes comments, whitespace and other trivia attached to identifiers.
    t.token().to_string()
}

fn literal(t: &TokenReference) -> Option<String> {
    let TokenType::StringLiteral { literal, .. } = t.token().token_type() else {
        return None;
    };
    let text = literal.as_str();
    // Leave escaped names and multiline payloads unresolved.
    (!text.is_empty()
        && text.len() <= 256
        && !text.contains(['\\', '"'])
        && !text.chars().any(char::is_control))
    .then(|| text.to_owned())
}

fn peel(mut expr: &Expression) -> &Expression {
    while let Expression::Parentheses { expression, .. }
    | Expression::TypeAssertion { expression, .. } = expr
    {
        expr = expression;
    }
    expr
}

#[derive(Clone, Debug)]
enum Value {
    Path { expr: String, leaf: String },
    Text(String),
    Loader,
    // Index of an Instance.new fact, shared across variable aliases.
    Created { index: usize, depth: usize },
    Unknown(String),
}

impl Value {
    fn unknown() -> Self {
        Self::Unknown("?".into())
    }

    fn child(self, leaf: String) -> Self {
        let Self::Path { expr, .. } = self else {
            return Self::Unknown(leaf);
        };
        if expr.len() + leaf.len() > 512 {
            return Self::unknown();
        }
        let key = if leaf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            format!(".{leaf}")
        } else {
            format!("[\"{leaf}\"]")
        };
        Self::Path {
            expr: expr + &key,
            leaf,
        }
    }

    fn dependency(self, line: usize) -> Require {
        let (expr, dynamic) = match self {
            Self::Text(text) => (format!("\"{text}\""), false),
            Self::Path { expr, .. } => (expr, false),
            Self::Unknown(label) => (label, true),
            _ => ("?".into(), true),
        };
        Require {
            expr,
            dynamic,
            line,
        }
    }
}

type Bindings = HashMap<String, Value>;

#[derive(Default)]
struct Analyzer {
    facts: Facts,
    scopes: Vec<Bindings>,
    // Parameters and loop variables become visible inside their block.
    // Keyed by AST node identity so nested expressions cannot consume them.
    parameters: HashMap<*const Block, Bindings>,
    creations: HashMap<usize, usize>,
    declarations: HashMap<String, usize>,
    type_depth: usize,
}

impl Analyzer {
    fn symbol(&mut self, node: &impl Node, kind: &str, name: String) {
        let start = line(node);
        if name.is_empty() || name.len() > 512 {
            return;
        }
        self.facts.symbols.push(Symbol {
            name,
            kind: kind.into(),
            line: start,
            end_line: node
                .end_position()
                .map_or(start, |pos| pos.line().max(start)),
        });
    }

    fn resolve(&self, id: &str) -> Value {
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.get(id) {
                return value.clone();
            }
        }
        match id {
            "require" => Value::Loader,
            "game" | "script" | "workspace" | "Instance" => Value::Path {
                expr: id.into(),
                leaf: id.into(),
            },
            _ => Value::Unknown(id.into()),
        }
    }

    fn bind(&mut self, id: String, mut value: Value, local: bool, at: usize) {
        if let Value::Created { index, .. } = value {
            let creation = &mut self.facts.remotes[index];
            if creation.name == "?" {
                creation.name = id.clone();
            }
        }
        if matches!(&value,Value::Unknown(s) if s=="?") {
            value = Value::Unknown(id.clone());
        }
        if !local {
            let depth = self.scopes.len();
            for (i, scope) in self.scopes.iter_mut().enumerate().rev() {
                if let Some(slot) = scope.get_mut(&id) {
                    // A branch or a closure may never run. Do not select one
                    // possible runtime receiver as the unique static answer.
                    *slot = if i + 1 == depth {
                        value
                    } else {
                        Value::Unknown(id)
                    };
                    return;
                }
            }
        }
        if self.scopes.len() == 1 {
            self.declarations.insert(id.clone(), at);
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(id, value);
        }
    }

    fn eval(&mut self, e: &Expression) -> Value {
        match peel(e) {
            Expression::String(s) => literal(s).map_or_else(Value::unknown, Value::Text),
            Expression::Var(Var::Name(t)) => self.resolve(&name(t)),
            Expression::Var(Var::Expression(v)) => self.chain(v.prefix(), v.suffixes(), false),
            Expression::FunctionCall(f) => self.chain(f.prefix(), f.suffixes(), false),
            Expression::Number(n) => Value::Unknown(name(n)),
            _ => Value::unknown(),
        }
    }

    fn arg(&mut self, args: &FunctionArgs) -> Value {
        match args {
            FunctionArgs::Parentheses { arguments, .. } => arguments
                .iter()
                .next()
                .map_or_else(Value::unknown, |arg| self.eval(arg)),
            FunctionArgs::String(s) => literal(s).map_or_else(Value::unknown, Value::Text),
            _ => Value::unknown(),
        }
    }

    fn key(&mut self, index: &Index) -> Option<String> {
        match index {
            Index::Dot { name: t, .. } => Some(name(t)),
            Index::Brackets { expression, .. } => match self.eval(expression) {
                Value::Text(s) => Some(s),
                _ => None,
            },
            _ => None,
        }
    }

    fn remote(&mut self, value: &Value, action: &str, at: usize) {
        let class = match action {
            "FireServer" | "FireClient" | "FireAllClients" | "OnServerEvent" | "OnClientEvent" => {
                "RemoteEvent"
            }
            "InvokeServer" | "InvokeClient" | "OnServerInvoke" | "OnClientInvoke" => {
                "RemoteFunction"
            }
            _ => return,
        };
        let (name, dynamic, class) = match value {
            Value::Path { leaf, .. } => (leaf.clone(), false, class.to_owned()),
            Value::Created { index, .. } => {
                let c = &self.facts.remotes[*index];
                (c.name.clone(), c.dynamic, c.class.clone())
            }
            Value::Unknown(s) => (s.clone(), true, class.to_owned()),
            _ => ("?".into(), true, class.to_owned()),
        };
        self.facts.remotes.push(Remote {
            name,
            dynamic,
            class,
            action: action.into(),
            line: at,
        });
    }

    // Observe call sites once during the AST walk. Re-evaluating the same
    // chain to bind an alias must not duplicate nested calls or callbacks.
    fn chain<'a>(
        &mut self,
        prefix: &Prefix,
        suffixes: impl Iterator<Item = &'a Suffix>,
        observe: bool,
    ) -> Value {
        let mut current = match prefix {
            Prefix::Name(t) => self.resolve(&name(t)),
            Prefix::Expression(e) => self.eval(e),
            _ => Value::unknown(),
        };
        let mut suffixes = suffixes.peekable();
        while let Some(suffix) = suffixes.next() {
            current = match suffix {
                Suffix::Index(index) => {
                    let Some(key) = self.key(index) else {
                        current = Value::unknown();
                        continue;
                    };
                    let called =
                        matches!(suffixes.peek(), Some(Suffix::Call(Call::AnonymousCall(_))));
                    if observe
                        && (called
                            || matches!(
                                key.as_str(),
                                "OnServerEvent"
                                    | "OnClientEvent"
                                    | "OnServerInvoke"
                                    | "OnClientInvoke"
                            ))
                    {
                        self.remote(&current, &key, line(index));
                    }
                    current.child(key)
                }
                Suffix::Call(Call::MethodCall(m)) => {
                    let method = name(m.name());
                    if observe {
                        self.remote(&current, &method, line(m.name()));
                    }
                    match method.as_str() {
                        "GetService" if matches!(&current,Value::Path{expr,..} if expr=="game") => {
                            match self.arg(m.args()) {
                                Value::Text(service) => Value::Path {
                                    expr: format!("game:GetService(\"{service}\")"),
                                    leaf: service,
                                },
                                _ => Value::unknown(),
                            }
                        }
                        // Recursive search can select any matching descendant.
                        "FindFirstChild" if matches!(m.args(), FunctionArgs::Parentheses {arguments, ..} if arguments.len() > 1) => {
                            Value::unknown()
                        }
                        "WaitForChild" | "FindFirstChild" => match self.arg(m.args()) {
                            Value::Text(child) => current.child(child),
                            _ => Value::unknown(),
                        },
                        _ => Value::unknown(),
                    }
                }
                Suffix::Call(Call::AnonymousCall(args)) => match current {
                    Value::Loader if observe => {
                        let dependency = self.arg(args).dependency(line(prefix));
                        self.facts.requires.push(dependency);
                        Value::unknown()
                    }
                    Value::Path { ref expr, .. } if expr == "Instance.new" => {
                        let key = prefix.start_position().map_or(0, |p| p.bytes());
                        if let Some(index) = self.creations.get(&key) {
                            Value::Created {
                                index: *index,
                                depth: self.scopes.len(),
                            }
                        } else if observe
                            && let Value::Text(class) = self.arg(args)
                            && matches!(
                                class.as_str(),
                                "RemoteEvent" | "RemoteFunction" | "UnreliableRemoteEvent"
                            )
                        {
                            let index = self.facts.remotes.len();
                            self.creations.insert(key, index);
                            self.facts.remotes.push(Remote {
                                class,
                                name: "?".into(),
                                action: "new".into(),
                                line: line(prefix),
                                dynamic: true,
                            });
                            Value::Created {
                                index,
                                depth: self.scopes.len(),
                            }
                        } else {
                            Value::unknown()
                        }
                    }
                    _ => Value::unknown(),
                },
                Suffix::TypeInstantiation(_) => current,
                _ => Value::unknown(),
            }
        }
        current
    }

    fn locals<'a>(
        &mut self,
        names: impl Iterator<Item = &'a TokenReference>,
        mut expressions: impl Iterator<Item = &'a Expression>,
    ) {
        let mut pending = Vec::new();
        for t in names {
            let id = name(t);
            let value = if let Some(e) = expressions.next() {
                if let Expression::Function(f) = peel(e) {
                    self.symbol(f.as_ref(), "local_function", id.clone());
                }
                self.eval(e)
            } else {
                Value::unknown()
            };
            pending.push((id, value, line(t)));
        }
        for (id, value, at) in pending {
            self.bind(id, value, true, at);
        }
    }
}

impl Visitor for Analyzer {
    fn visit_block(&mut self, block: &Block) {
        self.scopes.push(
            self.parameters
                .remove(&std::ptr::from_ref(block))
                .unwrap_or_default(),
        );
    }
    fn visit_block_end(&mut self, _: &Block) {
        self.scopes.pop();
    }
    fn visit_function_body(&mut self, body: &FunctionBody) {
        let mut params = Bindings::new();
        for parameter in body.parameters() {
            if let Parameter::Name(t) = parameter {
                params.insert(name(t), Value::Unknown(name(t)));
            }
        }
        self.parameters
            .insert(std::ptr::from_ref(body.block()), params);
    }
    fn visit_type_info(&mut self, _: &full_moon::ast::luau::TypeInfo) {
        self.type_depth += 1;
    }
    fn visit_type_info_end(&mut self, _: &full_moon::ast::luau::TypeInfo) {
        self.type_depth -= 1;
    }
    fn visit_function_call(&mut self, f: &FunctionCall) {
        if self.type_depth == 0 {
            self.chain(f.prefix(), f.suffixes(), true);
        }
    }
    fn visit_var_expression(&mut self, v: &VarExpression) {
        if self.type_depth == 0 {
            self.chain(v.prefix(), v.suffixes(), true);
        }
    }
    fn visit_field(&mut self, f: &Field) {
        if let Field::NameKey { key, value, .. } = f
            && matches!(peel(value), Expression::Function(_))
        {
            self.symbol(f, "function", name(key));
        }
    }
    fn visit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::LocalFunction(f) => {
                self.symbol(stmt, "local_function", name(f.name()));
                self.bind(name(f.name()), Value::unknown(), true, line(stmt));
            }
            Stmt::ConstFunction(f) => {
                self.symbol(stmt, "local_function", name(f.name()));
                self.bind(name(f.name()), Value::unknown(), true, line(stmt));
            }
            Stmt::FunctionDeclaration(f) => {
                let mut id = f
                    .name()
                    .names()
                    .iter()
                    .map(name)
                    .collect::<Vec<_>>()
                    .join(".");
                let kind = if let Some(method) = f.name().method_name() {
                    id.push(':');
                    id.push_str(&name(method));
                    "method"
                } else {
                    if let Some((parent, action)) = id.rsplit_once('.') {
                        if matches!(action, "OnServerInvoke" | "OnClientInvoke") {
                            let mut parts = parent.split('.');
                            let root = self.resolve(parts.next().unwrap_or_default());
                            let receiver = parts.fold(root, |v, part| v.child(part.into()));
                            self.remote(&receiver, action, line(stmt));
                        }
                    } else {
                        self.bind(id.clone(), Value::unknown(), false, line(stmt));
                    }
                    "function"
                };
                self.symbol(stmt, kind, id);
            }
            Stmt::ExportedTypeDeclaration(t) => self.symbol(
                stmt,
                "exported_type",
                name(t.type_declaration().type_name()),
            ),
            Stmt::TypeDeclaration(t) => self.symbol(stmt, "type", name(t.type_name())),
            Stmt::ExportedTypeFunction(t) => self.symbol(
                stmt,
                "exported_type_function",
                name(t.type_function().function_name()),
            ),
            Stmt::TypeFunction(t) => self.symbol(stmt, "type_function", name(t.function_name())),
            Stmt::GenericFor(f) => {
                self.parameters.insert(
                    std::ptr::from_ref(f.block()),
                    f.names()
                        .iter()
                        .map(|t| (name(t), Value::Unknown(name(t))))
                        .collect(),
                );
            }
            Stmt::NumericFor(f) => {
                let id = name(f.index_variable());
                self.parameters.insert(
                    std::ptr::from_ref(f.block()),
                    Bindings::from([(id.clone(), Value::Unknown(id))]),
                );
            }
            _ => {}
        }
    }

    fn visit_stmt_end(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::LocalAssignment(a) => self.locals(a.names().iter(), a.expressions().iter()),
            Stmt::ConstAssignment(a) => self.locals(a.names().iter(), a.expressions().iter()),
            Stmt::Assignment(a) => {
                let mut pending = vec![];
                let mut values = a.expressions().iter();
                for var in a.variables() {
                    let rhs = values.next();
                    let value = rhs.map_or_else(Value::unknown, |e| self.eval(e));
                    if rhs.is_some_and(|e| matches!(peel(e), Expression::Function(_))) {
                        let label = var
                            .tokens()
                            .map(|t| t.token().to_string())
                            .collect::<String>();
                        if label
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_'))
                        {
                            self.symbol(stmt, "function", label);
                        }
                    }
                    match var {
                        Var::Name(t) => pending.push((name(t), value)),
                        Var::Expression(v) => {
                            let Prefix::Name(t) = v.prefix() else {
                                continue;
                            };
                            let Value::Created { index: i, depth } = self.resolve(&name(t)) else {
                                continue;
                            };
                            let mut suffixes = v.suffixes();
                            let Some(Suffix::Index(index)) = suffixes.next() else {
                                continue;
                            };
                            if suffixes.next().is_some()
                                || self.key(index).as_deref() != Some("Name")
                            {
                                continue;
                            }
                            let creation = &mut self.facts.remotes[i];
                            if let Value::Text(new_name) = value
                                && depth == self.scopes.len()
                            {
                                creation.name = new_name;
                                creation.dynamic = false;
                            } else {
                                creation.dynamic = true;
                            }
                        }
                        _ => {}
                    }
                }
                for (id, value) in pending {
                    self.bind(id, value, false, line(stmt));
                }
            }
            Stmt::CompoundAssignment(a) => {
                let Var::Name(t) = a.lhs() else { return };
                self.bind(name(t), Value::unknown(), false, line(stmt))
            }
            _ => {}
        }
    }
}

pub fn parse(path: &str, source: &str) -> Facts {
    let parsed =
        full_moon::parse_fallible(source.trim_start_matches('\u{feff}'), LuaVersion::luau());
    let mut analyzer = Analyzer::default();
    for error in parsed.errors().iter().take(12) {
        let (at, _) = error.range();
        let label = match error {
            full_moon::Error::AstError(_) => "syntax error",
            full_moon::Error::TokenizerError(_) => "invalid token",
        };
        analyzer.facts.diagnostics.push(format!(
            "Luau {label} at {}:{} (partial AST)",
            at.line().max(1),
            at.character().max(1)
        ));
    }
    analyzer.visit_ast(parsed.ast());
    let mut parts = path.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    if let Some(LastStmt::Return(r)) = parsed.ast().nodes().last_stmt()
        && let Some(result) = r.returns().iter().next()
        && !stem.ends_with(".server")
        && !stem.ends_with(".client")
    {
        let fallback = if stem == "init" {
            parts.next().unwrap_or(stem)
        } else {
            stem
        };
        let module = match peel(result) {
            Expression::Var(Var::Name(t)) => name(t),
            _ => fallback.to_owned(),
        };
        let start = analyzer
            .declarations
            .get(&module)
            .copied()
            .unwrap_or_else(|| line(r));
        analyzer.symbol(r, "module", module);
        if let Some(sym) = analyzer.facts.symbols.last_mut()
            && sym.kind == "module"
        {
            sym.line = start;
        }
    }
    analyzer.facts.symbols.sort_by_key(|s| s.line);
    analyzer.facts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(source: &str) -> Facts {
        let facts = parse("src/Shared/Inventory.luau", source);
        assert!(facts.diagnostics.is_empty(), "{facts:?}");
        facts
    }

    #[test]
    fn typed_declarations_module_and_function_positions() {
        let f = clean(
            r#"--!strict
export type Bag<T> = { items: {T} }
type Count = number
local Inventory = {}
local function count<T>(bag: Bag<T>): Count
    return #bag.items
end
function Inventory:Clear() end
Inventory.Add = function() end
local ready = function() return true end
return Inventory"#,
        );
        let symbols: Vec<_> = f
            .symbols
            .iter()
            .map(|s| (s.kind.as_str(), s.name.as_str(), s.line, s.end_line))
            .collect();
        assert_eq!(
            symbols,
            [
                ("exported_type", "Bag", 2, 2),
                ("type", "Count", 3, 3),
                ("module", "Inventory", 4, 11),
                ("local_function", "count", 5, 7),
                ("method", "Inventory:Clear", 8, 8),
                ("function", "Inventory.Add", 9, 9),
                ("local_function", "ready", 10, 10),
            ]
        );
    }

    #[test]
    fn require_paths_follow_aliases_and_shadowing() {
        let f = clean(
            r#"local RS = game:GetService("ReplicatedStorage")
local shared = RS:WaitForChild("Shared")
local read, cfg = require, "Config"
local config = read(shared[cfg]) :: any
local util = require(script.Parent:FindFirstChild("Util"))
local function load(shared)
    return require(shared.Types)
end
do
    local require = function() end
    require(script.Parent.Fake)
end
local sibling = require '../Gui'
local computed = require(script.Parent[pick()])
local asset = require(1234)
return require(shared.Tools)"#,
        );
        let dependencies: Vec<_> = f
            .requires
            .iter()
            .map(|r| (r.expr.as_str(), r.line, r.dynamic))
            .collect();
        assert_eq!(
            dependencies,
            [
                (
                    "game:GetService(\"ReplicatedStorage\").Shared.Config",
                    4,
                    false
                ),
                ("script.Parent.Util", 5, false),
                ("Types", 7, true),
                ("\"../Gui\"", 13, false),
                ("?", 14, true),
                ("1234", 15, true),
                (
                    "game:GetService(\"ReplicatedStorage\").Shared.Tools",
                    16,
                    false
                ),
            ]
        );
    }

    #[test]
    fn remotes_include_typed_callbacks_creations_and_unknown_receivers() {
        let f = clean(
            r#"local service = game:GetService("ReplicatedStorage")
local event = service.Remotes:WaitForChild("Buy") :: RemoteEvent
event:FireServer("secret payload")
event.OnServerEvent:Connect(function(player) event:FireClient(player) end)
local rf = Instance.new("RemoteFunction")
rf.Name = "Quote"
rf.OnServerInvoke = function() return 1 end
local result = rf:InvokeServer()
local arbitrary = service.Remotes[getName()]
arbitrary:FireAllClients()
service.Remotes['Push'].OnClientEvent:Once(function() end)"#,
        );
        let events: Vec<_> = f
            .remotes
            .iter()
            .map(|r| (r.name.as_str(), r.action.as_str(), r.line, r.dynamic))
            .collect();
        assert_eq!(
            events,
            [
                ("Buy", "FireServer", 3, false),
                ("Buy", "OnServerEvent", 4, false),
                ("Buy", "FireClient", 4, false),
                ("Quote", "new", 5, false),
                ("Quote", "OnServerInvoke", 7, false),
                ("Quote", "InvokeServer", 8, false),
                ("arbitrary", "FireAllClients", 10, true),
                ("Push", "OnClientEvent", 11, false)
            ]
        );
        assert_eq!(f.remotes[3].class, "RemoteFunction");
        assert_eq!(f.remotes[0].class, "RemoteEvent");
        assert!(
            !serde_json::to_string(&f)
                .unwrap()
                .contains("secret payload")
        );
    }

    #[test]
    fn comments_literals_and_type_only_lookups_are_not_runtime_dependencies() {
        let f = clean(
            r#"--[[ require(script.Fake) ]]
local example = 'game.Fake:FireServer()'
local other = [=[require(script.Leak)]=]
local message = "event.OnServerEvent"
type Result = typeof(require(script.TypeOnly))
return { count = function() return 0 end }"#,
        );
        assert!(f.remotes.is_empty() && f.requires.is_empty(), "{f:?}");
        assert!(
            f.symbols
                .iter()
                .any(|s| s.name == "count" && s.kind == "function")
        );
        assert!(
            f.symbols
                .iter()
                .any(|s| s.name == "Inventory" && s.kind == "module")
        );
    }

    #[test]
    fn recursive_children_conditional_names_and_nested_callback_paths() {
        let f = clean(
            r#"local event = Instance.new("RemoteEvent")
if enabled then event.Name = "Maybe" end
event:FireServer()
function game.ReplicatedStorage.Quote.OnServerInvoke() end
return require(script.Parent:FindFirstChild("Nested", true))"#,
        );
        assert!(f.remotes[0].dynamic && f.remotes[1].dynamic);
        assert_eq!(f.remotes[2].name, "Quote");
        assert!(!f.remotes[2].dynamic);
        assert!(f.requires[0].dynamic);
        assert!(parse("Run.server.luau", "return 1").symbols.is_empty());
        assert!(parse("Run.luau", "return").symbols.is_empty());
        assert_eq!(
            parse("Store/init.luau", "return {}").symbols[0].name,
            "Store"
        );
    }

    #[test]
    fn syntax_errors_preserve_prior_facts_and_do_not_embed_source() {
        let f = parse(
            "Broken.luau",
            "local ok = require(script.Parent.Ready)\nlocal secret = 'do not retain",
        );
        assert!(!f.diagnostics.is_empty());
        assert_eq!(f.requires[0].expr, "script.Parent.Ready");
        assert!(!serde_json::to_string(&f).unwrap().contains("do not retain"));
    }
}
