//! Luau facts from the recovered syntax tree. Nothing in a game is executed.
//!
//! Calls through the optional `instrumentation/Trace.luau` module count as the
//! Roblox remote action they wrap, but only when the receiver is the result of
//! an explicit `require(...Trace)` in scope and the wrapper fits the script's
//! side (`.server` / `.client`). Wrapper bodies are never evaluated.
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
    /// Static instance path of the remote when the code alone fixes it: a
    /// service or `script`, then `.Name`, `.Parent` or `["Name"]` steps, as in
    /// `ReplicatedStorage.Remotes.Buy` or `script.Parent.Buy`. `None` when the
    /// parent is unknown, computed at run time or assigned more than once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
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

/// Remote wrappers of `instrumentation/Trace.luau`. Other members (`start`,
/// `mark`, `watch`, `export`, ...) touch no remote.
const WRAPPERS: [&str; 6] = [
    "fireServer",
    "fireClient",
    "fireAllClients",
    "invokeServer",
    "handleInvoke",
    "observe",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    Server,
    Client,
}

/// True when a `require` argument names the Trace module itself:
/// `...:WaitForChild("Trace")`, `script.Parent.Trace` or `"./Trace"`.
fn traces(target: &Value) -> bool {
    match target {
        Value::Path { leaf, .. } => leaf == "Trace",
        Value::Text(path) => {
            let file = path.rsplit('/').next().unwrap_or(path);
            let stem = file
                .strip_suffix(".luau")
                .or_else(|| file.strip_suffix(".lua"))
                .unwrap_or(file);
            stem == "Trace"
        }
        _ => false,
    }
}

fn identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Parent,
    Child(String),
}

/// Statically known instance location. `root` is a service name, `script`,
/// or empty for `game` itself. Only instance names from the code are kept.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    root: String,
    steps: Vec<Step>,
}

impl Place {
    fn root(root: &str) -> Self {
        Self {
            root: root.into(),
            steps: Vec::new(),
        }
    }

    /// `property` is true for `.X` / `["X"]` (where `Parent` is the property)
    /// and false for `WaitForChild` / `FindFirstChild` (always a child).
    fn index(mut self, leaf: &str, property: bool) -> Option<Self> {
        if property && leaf == "Parent" {
            match self.steps.last() {
                Some(Step::Child(_)) => {
                    self.steps.pop();
                }
                _ if self.root == "script" => self.steps.push(Step::Parent),
                // Above a service or game: not a static location.
                _ => return None,
            }
        } else if self.root.is_empty() {
            if leaf == "script" {
                return None;
            }
            self.root = leaf.into();
        } else {
            self.steps.push(Step::Child(leaf.into()));
        }
        (self.steps.len() <= 64).then_some(self)
    }

    fn render(&self) -> Option<String> {
        if !identifier(&self.root) {
            return None;
        }
        let mut out = self.root.clone();
        for step in &self.steps {
            match step {
                Step::Parent => out.push_str(".Parent"),
                Step::Child(n) if identifier(n) && n != "Parent" => {
                    out.push('.');
                    out.push_str(n);
                }
                Step::Child(n) => {
                    out.push_str("[\"");
                    out.push_str(n);
                    out.push_str("\"]");
                }
            }
        }
        (out.len() <= 512).then_some(out)
    }
}

/// What the code says about one `Instance.new` remote across the file.
#[derive(Default)]
struct Creation {
    names: usize,
    parents: usize,
    parent: Option<Place>,
    unknown_parent: bool,
    // Remote facts observed through an alias of this instance.
    derived: Vec<usize>,
}

#[derive(Clone, Debug)]
enum Value {
    Path {
        expr: String,
        leaf: String,
        at: Option<Place>,
    },
    Text(String),
    // A plain decimal literal such as an asset id.
    Number(String),
    Loader,
    // Index of an Instance.new fact, shared across variable aliases.
    Created {
        index: usize,
        depth: usize,
    },
    /// Result of an explicit `require(...Trace)`.
    TraceModule,
    /// One remote wrapper of that module, e.g. `Trace.fireServer`.
    TraceWrapper(&'static str),
    Unknown(String),
}

impl Value {
    fn unknown() -> Self {
        Self::Unknown("?".into())
    }

    fn child(self, leaf: String, property: bool) -> Self {
        if matches!(self, Self::TraceModule) {
            return WRAPPERS
                .iter()
                .find(|w| **w == leaf)
                .map_or(Self::Unknown(leaf), |w| Self::TraceWrapper(w));
        }
        let Self::Path { expr, at, .. } = self else {
            return Self::Unknown(leaf);
        };
        if expr.len() + leaf.len() > 512 {
            return Self::unknown();
        }
        // A named child can be called "Parent". Keep it distinct from the
        // instance property when serializing require paths for the graph.
        let key = if identifier(&leaf) && (property || leaf != "Parent") {
            format!(".{leaf}")
        } else {
            format!("[\"{leaf}\"]")
        };
        let at = at.and_then(|p| p.index(&leaf, property));
        Self::Path {
            expr: expr + &key,
            leaf,
            at,
        }
    }

    fn dependency(self, line: usize) -> Require {
        let (expr, dynamic) = match self {
            Self::Text(text) => (format!("\"{text}\""), false),
            Self::Path { expr, .. } => (expr, false),
            // `require(assetId)` statically names a package outside the project.
            Self::Number(id) => (id, false),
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
    created: HashMap<usize, Creation>,
    declarations: HashMap<String, usize>,
    type_depth: usize,
    // Side from the file name; `None` for modules shared by both runtimes.
    side: Option<Side>,
    // `function T.<wrapper>(param, ...)`: table, first line, last line, param.
    wrappers: Vec<(String, usize, usize, String)>,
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
                at: match id {
                    "game" => Some(Place::root("")),
                    "script" => Some(Place::root("script")),
                    "workspace" => Some(Place::root("Workspace")),
                    _ => None,
                },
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
            Expression::Number(n) => {
                let text = name(n);
                if !text.is_empty() && text.len() <= 20 && text.chars().all(|c| c.is_ascii_digit())
                {
                    Value::Number(text)
                } else {
                    Value::Unknown(text)
                }
            }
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
        let (name, dynamic, class, path) = match value {
            Value::Path { leaf, at, .. } => (
                leaf.clone(),
                false,
                class.to_owned(),
                at.as_ref().and_then(Place::render),
            ),
            Value::Created { index, .. } => {
                let c = &self.facts.remotes[*index];
                let fact = (c.name.clone(), c.dynamic, c.class.clone(), None);
                let next = self.facts.remotes.len();
                self.created.entry(*index).or_default().derived.push(next);
                fact
            }
            Value::Unknown(s) => (s.clone(), true, class.to_owned(), None),
            _ => ("?".into(), true, class.to_owned(), None),
        };
        self.facts.remotes.push(Remote {
            name,
            dynamic,
            class,
            action: action.into(),
            line: at,
            path,
        });
    }

    /// `Trace.<wrapper>(remote, ...)` stands for the wrapped remote action at
    /// this call site. A wrapper for the other side, or `observe` in a module
    /// whose side is unknown, records nothing; so does a created remote whose
    /// class the wrapper rejects at run time. Only the first argument is read.
    fn trace_call(&mut self, wrapper: &str, args: &FunctionArgs, at: usize) {
        let action = match (wrapper, self.side) {
            ("fireServer" | "invokeServer", Some(Side::Server))
            | ("fireClient" | "fireAllClients" | "handleInvoke", Some(Side::Client)) => return,
            ("fireServer", _) => "FireServer",
            ("fireClient", _) => "FireClient",
            ("fireAllClients", _) => "FireAllClients",
            ("invokeServer", _) => "InvokeServer",
            ("handleInvoke", _) => "OnServerInvoke",
            ("observe", Some(Side::Server)) => "OnServerEvent",
            ("observe", Some(Side::Client)) => "OnClientEvent",
            _ => return,
        };
        let target = self.arg(args);
        if let Value::Created { index, .. } = &target {
            let function = self.facts.remotes[*index].class == "RemoteFunction";
            if function != matches!(action, "InvokeServer" | "OnServerInvoke") {
                return;
            }
        }
        self.remote(&target, action, at);
    }

    fn set_parent(&mut self, index: usize, parent: Value, same_scope: bool) {
        let c = self.created.entry(index).or_default();
        c.parents += 1;
        match parent {
            Value::Path { at: Some(p), .. } if same_scope && c.parents == 1 => c.parent = Some(p),
            _ => c.unknown_parent = true,
        }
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
                    current.child(key, true)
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
                                    at: Some(Place::root(&service)),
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
                            Value::Text(child) => current.child(child, false),
                            _ => Value::unknown(),
                        },
                        _ => Value::unknown(),
                    }
                }
                Suffix::Call(Call::AnonymousCall(args)) => match current {
                    Value::Loader => {
                        let target = self.arg(args);
                        let module = traces(&target);
                        if observe {
                            self.facts.requires.push(target.dependency(line(prefix)));
                        }
                        if module {
                            Value::TraceModule
                        } else {
                            Value::unknown()
                        }
                    }
                    Value::TraceWrapper(wrapper) => {
                        if observe {
                            self.trace_call(wrapper, args, line(args));
                        }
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
                                path: None,
                            });
                            self.created.insert(index, Creation::default());
                            // Instance.new(class, parent)
                            if let FunctionArgs::Parentheses { arguments, .. } = args.as_ref()
                                && let Some(parent) = arguments.iter().nth(1)
                            {
                                let parent = self.eval(parent);
                                self.set_parent(index, parent, true);
                            }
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
                            let receiver = parts.fold(root, |v, part| v.child(part.into(), true));
                            self.remote(&receiver, action, line(stmt));
                        }
                    } else {
                        self.bind(id.clone(), Value::unknown(), false, line(stmt));
                    }
                    if let Some((table, wrapper)) = id.rsplit_once('.')
                        && WRAPPERS.contains(&wrapper)
                        && let Some(Parameter::Name(param)) = f.body().parameters().iter().next()
                    {
                        let start = line(stmt);
                        let end = stmt.end_position().map_or(start, |p| p.line().max(start));
                        self.wrappers
                            .push((table.to_owned(), start, end, name(param)));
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
                            if suffixes.next().is_some() {
                                continue;
                            }
                            let same_scope = depth == self.scopes.len();
                            match self.key(index).as_deref() {
                                Some("Name") => {
                                    let c = self.created.entry(i).or_default();
                                    c.names += 1;
                                    let first = c.names == 1;
                                    let creation = &mut self.facts.remotes[i];
                                    if first
                                        && same_scope
                                        && let Value::Text(new_name) = value
                                    {
                                        creation.name = new_name;
                                        creation.dynamic = false;
                                    } else {
                                        // Renamed again, conditionally or to a computed name.
                                        creation.dynamic = true;
                                    }
                                }
                                Some("Parent") => self.set_parent(i, value, same_scope),
                                _ => {}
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
    let mut parts = path.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let fallback = if stem == "init" {
        parts.next().unwrap_or(stem)
    } else {
        stem
    };
    let mut analyzer = Analyzer {
        side: if stem.ends_with(".server") {
            Some(Side::Server)
        } else if stem.ends_with(".client") {
            Some(Side::Client)
        } else {
            None
        },
        ..Analyzer::default()
    };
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
    // All aliases of an Instance.new remote name the same instance: give its
    // facts the final name, and a path only for one static parent and name.
    for (index, c) in std::mem::take(&mut analyzer.created) {
        let base = &analyzer.facts.remotes[index];
        let (name, dynamic) = (base.name.clone(), base.dynamic);
        let path = c
            .parent
            .filter(|_| !dynamic && c.parents == 1 && !c.unknown_parent)
            .and_then(|p| p.index(&name, false))
            .and_then(|p| p.render());
        for i in std::iter::once(index).chain(c.derived) {
            let r = &mut analyzer.facts.remotes[i];
            r.name.clone_from(&name);
            r.dynamic = dynamic;
            r.path.clone_from(&path);
        }
    }
    let mut module_name = None;
    if let Some(LastStmt::Return(r)) = parsed.ast().nodes().last_stmt()
        && let Some(result) = r.returns().iter().next()
        && !stem.ends_with(".server")
        && !stem.ends_with(".client")
    {
        let module = match peel(result) {
            Expression::Var(Var::Name(t)) => name(t),
            _ => fallback.to_owned(),
        };
        let start = analyzer
            .declarations
            .get(&module)
            .copied()
            .unwrap_or_else(|| line(r));
        module_name = Some(module.clone());
        analyzer.symbol(r, "module", module);
        if let Some(sym) = analyzer.facts.symbols.last_mut()
            && sym.kind == "module"
        {
            sym.line = start;
        }
    }
    // Inside the Trace module the wrappers forward to whatever remote they get:
    // `remote:FireServer(...)` there is no edge of the game. Drop exactly those
    // receiver-parameter facts; static remotes in the module stay.
    let wrappers = std::mem::take(&mut analyzer.wrappers);
    if fallback == "Trace"
        && let Some(module) = &module_name
    {
        let spans: Vec<_> = wrappers.iter().filter(|w| &w.0 == module).collect();
        analyzer.facts.remotes.retain(|r| {
            !(r.dynamic
                && spans.iter().any(|(_, start, end, param)| {
                    (*start..=*end).contains(&r.line) && r.name == *param
                }))
        });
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
                ("1234", 15, false),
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
    fn require_paths_distinguish_named_children_from_instance_properties() {
        let f = clean(
            r#"local a = require(script:WaitForChild("Parent"))
local b = require(script:FindFirstChild("123"))
local c = require(script["Parent"].Ready)"#,
        );
        assert_eq!(f.requires[0].expr, r#"script["Parent"]"#);
        assert_eq!(f.requires[1].expr, r#"script["123"]"#);
        assert_eq!(f.requires[2].expr, "script.Parent.Ready");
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

    fn paths(f: &Facts) -> Vec<(&str, &str, Option<&str>, bool)> {
        f.remotes
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.action.as_str(),
                    r.path.as_deref(),
                    r.dynamic,
                )
            })
            .collect()
    }

    #[test]
    fn remote_paths_keep_the_parent_for_equal_leaf_names() {
        let f = clean(
            r#"local RS = game:GetService("ReplicatedStorage")
RS.Shop.Update:FireServer("secret payload")
RS:WaitForChild("Inventory").Update.OnClientEvent:Connect(function() end)
game.ReplicatedStorage["Odd Name"]:FireServer()
workspace.Net.Ping:FireServer()
script.Parent.Parent:WaitForChild("Parent").Local:FireServer()
RS.Shop.Parent.Inventory.Update:FireServer()
local function relay(folder) folder.Update:FireServer() end
game.Parent.X:FireServer()"#,
        );
        assert_eq!(
            paths(&f),
            [
                (
                    "Update",
                    "FireServer",
                    Some("ReplicatedStorage.Shop.Update"),
                    false
                ),
                (
                    "Update",
                    "OnClientEvent",
                    Some("ReplicatedStorage.Inventory.Update"),
                    false
                ),
                (
                    "Odd Name",
                    "FireServer",
                    Some("ReplicatedStorage[\"Odd Name\"]"),
                    false
                ),
                ("Ping", "FireServer", Some("Workspace.Net.Ping"), false),
                (
                    "Local",
                    "FireServer",
                    Some("script.Parent.Parent[\"Parent\"].Local"),
                    false
                ),
                (
                    "Update",
                    "FireServer",
                    Some("ReplicatedStorage.Inventory.Update"),
                    false
                ),
                ("Update", "FireServer", None, true),
                ("X", "FireServer", None, false),
            ]
        );
        // Paths hold instance names only, never arguments or function names.
        let json = serde_json::to_string(&f.remotes).unwrap();
        assert!(!json.contains("secret payload") && !json.contains("relay"));
        // Facts without a known path keep the 0.3 JSON shape.
        assert!(
            !serde_json::to_string(&f.remotes[6])
                .unwrap()
                .contains("path")
        );
        let old: Remote = serde_json::from_str(
            r#"{"name":"Buy","class":"RemoteEvent","action":"FireServer","line":1,"dynamic":false}"#,
        )
        .unwrap();
        assert!(old.path.is_none());
    }

    #[test]
    fn created_remotes_get_a_path_only_from_one_static_parent_and_name() {
        let f = clean(
            r#"local RS = game:GetService("ReplicatedStorage")
local tick = Instance.new("UnreliableRemoteEvent")
tick:FireAllClients()
tick.Name = "Tick"
tick.Parent = RS.Net
local quote = Instance.new("RemoteFunction", RS.Api)
quote.Name = "Quote"
local twice = Instance.new("RemoteEvent")
twice.Name = "A"
twice.Name = "B"
twice.Parent = RS
twice:FireServer()
local moved = Instance.new("RemoteEvent", RS)
moved.Name = "Moved"
moved.Parent = RS.Other
local loose = Instance.new("RemoteEvent")
loose.Name = "Loose"
if ready then loose.Parent = RS end"#,
        );
        assert_eq!(
            paths(&f),
            [
                ("Tick", "new", Some("ReplicatedStorage.Net.Tick"), false),
                (
                    "Tick",
                    "FireAllClients",
                    Some("ReplicatedStorage.Net.Tick"),
                    false
                ),
                ("Quote", "new", Some("ReplicatedStorage.Api.Quote"), false),
                ("A", "new", None, true),
                ("A", "FireServer", None, true),
                ("Moved", "new", None, false),
                ("Loose", "new", None, false),
            ]
        );
        assert_eq!(f.remotes[1].class, "UnreliableRemoteEvent");
    }

    #[test]
    fn numeric_requires_are_static_external_packages() {
        let f = clean(
            "local a = require(1234)\nlocal id = 99\nlocal b = require(id)\nlocal c = require(0x10)",
        );
        let got: Vec<_> = f
            .requires
            .iter()
            .map(|r| (r.expr.as_str(), r.dynamic))
            .collect();
        assert_eq!(got, [("1234", false), ("99", false), ("0x10", true)]);
    }

    fn sided(path: &str, source: &str) -> Facts {
        let facts = parse(path, source);
        assert!(facts.diagnostics.is_empty(), "{facts:?}");
        facts
    }

    #[test]
    fn trace_wrappers_on_the_server_map_to_the_wrapped_actions() {
        let f = sided(
            "src/ServerScriptService/QAServer.server.luau",
            r#"local ReplicatedStorage = game:GetService("ReplicatedStorage")
local QAShared = ReplicatedStorage:WaitForChild("QAShared")
local Trace = require(QAShared:WaitForChild("Trace"))
Trace.start()
local buy = Instance.new("RemoteFunction")
buy.Name = "QABuy"
Trace.handleInvoke(buy, function(player, itemId)
    Trace.mark("buy_ok", "done")
    return { ok = true }
end)
buy.Parent = ReplicatedStorage
local report = Instance.new("RemoteEvent")
report.Name = "QAClientReport"
Trace.observe(report)
report.Parent = ReplicatedStorage
Trace.fireAllClients(report, "secret payload")
Trace.fireClient(ReplicatedStorage.Net.Toast, player)
Trace.fireServer(report)
Trace.invokeServer(buy)"#,
        );
        let buy = Some("ReplicatedStorage.QABuy");
        let report = Some("ReplicatedStorage.QAClientReport");
        assert_eq!(
            paths(&f),
            [
                ("QABuy", "new", buy, false),
                ("QABuy", "OnServerInvoke", buy, false),
                ("QAClientReport", "new", report, false),
                ("QAClientReport", "OnServerEvent", report, false),
                ("QAClientReport", "FireAllClients", report, false),
                (
                    "Toast",
                    "FireClient",
                    Some("ReplicatedStorage.Net.Toast"),
                    false
                ),
            ]
        );
        let lines: Vec<_> = f.remotes.iter().map(|r| r.line).collect();
        assert_eq!(lines, [5, 7, 12, 14, 16, 17]);
        assert_eq!(f.remotes[1].class, "RemoteFunction");
        assert_eq!(f.remotes[3].class, "RemoteEvent");
        assert_eq!(
            f.requires[0].expr,
            "game:GetService(\"ReplicatedStorage\").QAShared.Trace"
        );
        assert!(
            !serde_json::to_string(&f)
                .unwrap()
                .contains("secret payload")
        );
    }

    #[test]
    fn trace_wrappers_on_the_client_map_to_the_wrapped_actions() {
        let f = sided(
            "src/StarterPlayer/StarterPlayerScripts/QAClient.client.luau",
            r#"local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Trace = require(ReplicatedStorage:WaitForChild("QAShared"):WaitForChild("Trace"))
local buy = ReplicatedStorage:WaitForChild("QABuy", 20) :: RemoteFunction
local report = ReplicatedStorage:WaitForChild("QAClientReport", 20) :: RemoteEvent
local first = Trace.invokeServer(buy, "small_parcel", 1)
Trace.observe(report)
Trace.fireServer(report, first)
Trace.handleInvoke(buy, function() end)
Trace.fireAllClients(report)
Trace.fireClient(report, nil)"#,
        );
        let buy = Some("ReplicatedStorage.QABuy");
        let report = Some("ReplicatedStorage.QAClientReport");
        assert_eq!(
            paths(&f),
            [
                ("QABuy", "InvokeServer", buy, false),
                ("QAClientReport", "OnClientEvent", report, false),
                ("QAClientReport", "FireServer", report, false),
            ]
        );
        let got: Vec<_> = f
            .remotes
            .iter()
            .map(|r| (r.class.as_str(), r.line))
            .collect();
        assert_eq!(
            got,
            [
                ("RemoteFunction", 5),
                ("RemoteEvent", 6),
                ("RemoteEvent", 7)
            ]
        );
    }

    #[test]
    fn trace_edges_need_an_explicit_require_and_mark_dynamic_targets() {
        let f = clean(
            r#"local RS = game:GetService("ReplicatedStorage")
local Trace = require(RS.Trace)
local Tracer = require(RS.Tracer)
local Ambient = shared.BraindeadTrace
Tracer.fireServer(RS.A)
Ambient.fireServer(RS.B)
Trace.fireServer(RS.Remotes[getName()])
Trace.observe(RS.C)
local fire = Trace.fireServer
fire(RS.D)
do
    local Trace = { fireServer = function() end }
    Trace.fireServer(RS.E)
end
local function relay(Trace, remote) Trace.fireServer(remote) end
local event = Instance.new("RemoteEvent")
Trace.invokeServer(event)
Trace.handleInvoke()
Trace:fireServer(RS.F)
local Text = require("./Trace")
Text.fireClient(RS.G)"#,
        );
        assert_eq!(
            paths(&f),
            [
                // Computed child name: the target is unknown.
                ("?", "FireServer", None, true),
                // An alias of a wrapper is still that wrapper.
                ("D", "FireServer", Some("ReplicatedStorage.D"), false),
                // invokeServer rejects a RemoteEvent: only its creation remains.
                ("event", "new", None, true),
                ("?", "OnServerInvoke", None, true),
                ("G", "FireClient", Some("ReplicatedStorage.G"), false),
            ]
        );
        let lines: Vec<_> = f.remotes.iter().map(|r| r.line).collect();
        assert_eq!(lines, [7, 10, 16, 18, 21]);
        // `observe` in a module used by both sides has no fixed direction.
        assert!(
            !f.remotes
                .iter()
                .any(|r| r.action.starts_with("On") && r.name == "C")
        );
        assert_eq!(f.requires.len(), 3);
    }

    #[test]
    fn the_trace_module_itself_has_no_forwarding_edges() {
        let source = include_str!("../../instrumentation/Trace.luau");
        let f = parse("instrumentation/Trace.luau", source);
        assert!(f.remotes.is_empty(), "{:?}", f.remotes);
        assert!(
            f.symbols
                .iter()
                .any(|s| s.kind == "module" && s.name == "Trace")
        );
        // The same code under another module name keeps its dynamic facts.
        let other = parse("src/Shared/Net.luau", source);
        assert!(
            other
                .remotes
                .iter()
                .any(|r| r.dynamic && r.name == "remote")
        );

        let small = r#"local Trace = {}
function Trace.fireServer(remote, ...)
    remote:FireServer(...)
    game.ReplicatedStorage.Log:FireServer()
end
function Trace.ping(remote) remote:FireServer() end
return Trace"#;
        let expected = [
            ("Log", "FireServer", Some("ReplicatedStorage.Log"), false),
            ("remote", "FireServer", None, true),
        ];
        for path in ["src/Shared/Trace.luau", "src/Shared/Trace/init.luau"] {
            let f = sided(path, small);
            assert_eq!(paths(&f), expected, "{path}");
            assert_eq!(f.remotes[1].line, 6);
        }
    }
}
