//! 只把已存函数当作线索。命令需要与执行记录一致，轮询需要后台会话的输出佐证。
use super::ast::{
    arguments, children, direct_tool, is_field, key_name, literal_string, only_child, parse,
    scope_names, sole_argument, source, unparen,
};
use super::{Script, MAX_VISITED};
use crate::agents::tool_ops::ExecState;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

const MAX_KEYS: usize = 128;
const MAX_FUNCTION_BYTES: usize = 8192;

#[derive(Clone, Copy)]
enum Helper {
    Command,
    Poll,
}

pub(in crate::agents::codex) enum Candidate {
    Command(String),
    Poll(u64),
}

#[derive(Default)]
pub(in crate::agents::codex) struct Tracker {
    known: HashMap<String, Helper>,
    pending: HashMap<String, (String, Helper)>,
}

fn label(keys: &mut Vec<String>, key: Option<&str>) {
    if keys.len() >= 8 { return; }
    let name = key.unwrap_or_default();
    let mut short: String = name.chars().take(40).filter(|c| !c.is_control()).collect();
    if !short.is_empty() && short.len() < name.len() { short.push('…'); }
    if !keys.contains(&short) { keys.push(short); }
}

fn key(call: Node<'_>, script: &str) -> Option<String> {
    let name = literal_string(children(arguments(call)?).next()?, script)?;
    (name.len() <= 256).then_some(name)
}

fn invocation(call: Node<'_>, script: &str) -> Option<String> {
    let eval = call.child_by_field_name("function")?;
    let load = sole_argument(eval, "eval", script)?;
    literal_string(sole_argument(load, "load", script)?, script)
}

/// 一个脚本能直接观察到的访问。普通数据写入和无法确认的函数定义都使旧定义失效。
#[derive(Default)]
pub(super) struct Access {
    state: ExecState,
    writes: HashMap<String, Option<Helper>>,
    uncertain: bool,
}

impl Access {
    pub fn read(script: &Script<'_>) -> Self {
        let text = script.source;
        let mut access = Self::default();
        if !["load", "store", "eval"].iter().any(|word| text.contains(word)) {
            return access;
        }
        let Some(root) = script.tree.as_ref().map(|tree| tree.root_node()).filter(|node| !node.has_error()) else {
            return Self { uncertain: true, ..access };
        };
        let mut nodes = vec![root];
        for _ in 0..MAX_VISITED {
            let Some(node) = nodes.pop() else { break };
            if nodes.len() + node.named_child_count() > MAX_VISITED || access.writes.len() >= MAX_KEYS {
                access.uncertain = true;
                break;
            }
            match node.kind() {
                "call_expression" => access.call(node, text),
                "identifier" | "shorthand_property_identifier" | "shorthand_property_identifier_pattern" => {
                    match source(node, text) {
                        "exit" | "globalThis" | "Function" => access.uncertain = true,
                        "load" | "store" | "eval" => {
                            access.uncertain |= !node.parent().is_some_and(|p| p.kind() == "call_expression" && is_field(p, "function", node));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            nodes.extend(children(node).rev());
        }
        access.uncertain |= !nodes.is_empty();
        access
    }

    fn call(&mut self, node: Node<'_>, text: &str) {
        let Some(callee) = node.child_by_field_name("function") else { return };
        match source(callee, text) {
            "load" => label(&mut self.state.reads, key(node, text).as_deref()),
            "eval" => {
                if sole_argument(node, "eval", text).and_then(|arg| sole_argument(arg, "load", text)).is_none() {
                    self.uncertain = true;
                }
            }
            "store" => self.store(node, text),
            _ => {
                if let Some(name) = invocation(node, text) {
                    label(&mut self.state.calls, Some(&name));
                }
            }
        }
    }

    fn store(&mut self, node: Node<'_>, text: &str) {
        let name = key(node, text);
        let value = arguments(node).and_then(|args| children(args).nth(1))
            .filter(|node| node.byte_range().len() <= MAX_FUNCTION_BYTES)
            .and_then(|node| literal_string(node, text));
        let function = value.as_deref().and_then(stored_function);
        let labels = if function.is_some() { &mut self.state.defines } else { &mut self.state.writes };
        label(labels, name.as_deref());
        let Some(name) = name else { self.uncertain = true; return };
        let top_level = node.parent().filter(|p| p.kind() == "expression_statement")
            .and_then(|p| p.parent()).is_some_and(|p| p.kind() == "program");
        let helper = function.filter(|_| top_level).and_then(|f| f.forward);
        self.writes.entry(name).and_modify(|binding| *binding = None).or_insert(helper);
    }

    pub fn summary(mut self) -> Option<ExecState> {
        let state = &mut self.state;
        state.reads.retain(|key| !state.calls.contains(key));
        (self.state != ExecState::default()).then_some(self.state)
    }
}

impl Tracker {
    pub fn start(&mut self, id: &str, script: &Script<'_>) -> (Option<ExecState>, Option<Candidate>) {
        let access = Access::read(script);
        if access.uncertain {
            *self = Self::default();
        } else {
            for (name, helper) in &access.writes {
                self.known.remove(name);
                // 两个未结束的脚本改写同一键时，无法确认最后的值。
                if self.pending.remove(name).is_some() || self.pending.len() >= MAX_KEYS { continue; }
                if let Some(helper) = helper {
                    self.pending.insert(name.clone(), (id.into(), *helper));
                }
            }
        }
        (access.summary(), self.candidate(script))
    }

    fn candidate(&self, script: &Script<'_>) -> Option<Candidate> {
        let call = script.sole_call()?;
        let helper = self.known.get(&invocation(call, script.source)?)?;
        let mut args = children(arguments(call)?);
        let first = args.next()?;
        if !args.all(|arg| arg.kind() == "number") { return None; }
        match helper {
            Helper::Command => Some(Candidate::Command(literal_string(first, script.source)?)),
            Helper::Poll if first.kind() == "number" => Some(Candidate::Poll(source(first, script.source).parse().ok()?)),
            Helper::Poll => None,
        }
    }

    pub fn has_pending(&self, id: &str) -> bool {
        self.pending.values().any(|(owner, _)| owner == id)
    }

    pub fn finish(&mut self, id: &str, completed: bool) {
        self.pending.retain(|name, (owner, helper)| {
            if owner != id { return true; }
            if completed && self.known.len() < MAX_KEYS {
                self.known.insert(name.clone(), *helper);
            }
            false
        });
    }
}

struct Function {
    forward: Option<Helper>,
}

/// 定义函数的标题也适用于无法静态还原的函数。
fn stored_function(text: &str) -> Option<Function> {
    if !text.contains("=>") && !text.contains("function") { return None; }
    let tree = parse(text)?;
    let root = tree.root_node();
    if root.has_error() { return None; }
    let statement = only_child(root)?;
    if statement.kind() != "expression_statement" { return None; }
    let function = unparen(only_child(statement)?);
    if !matches!(function.kind(), "arrow_function" | "function_expression") { return None; }
    Some(Function { forward: forwarded_tool(function, text) })
}

/// 只认首个形参原样传给 cmd 或 session_id 的调用。改变目录、变换参数等都保留独立卡片。
fn forwarded_tool(function: Node<'_>, script: &str) -> Option<Helper> {
    let body = function.child_by_field_name("body")?;
    if scope_names(function, script).into_iter().chain(scope_names(body, script))
        .any(|name| matches!(name, "load" | "store" | "text" | "tools" | "JSON")) { return None; }
    let params: Vec<_> = match function.child_by_field_name("parameter") {
        Some(parameter) => vec![parameter],
        None => children(function.child_by_field_name("parameters")?).collect(),
    };
    let first = *params.first()?;
    if first.kind() != "identifier" || !params.iter().skip(1).all(|param| {
        param.kind() == "identifier" || param.kind() == "assignment_pattern"
            && param.child_by_field_name("left").is_some_and(|n| n.kind() == "identifier")
            && param.child_by_field_name("right").is_some_and(|n| n.kind() == "number")
    }) { return None; }
    let statements: Vec<_> = if body.kind() == "statement_block" { children(body).collect() } else { vec![body] };
    let (statement, rest) = statements.split_first()?;
    let call = awaited_call(*statement, script)?;
    let (helper, field) = match direct_tool(call, script)?.as_ref() {
        "exec_command" => (Helper::Command, "cmd"),
        "write_stdin" => (Helper::Poll, "session_id"),
        _ => return None,
    };
    let object = unparen(only_child(arguments(call)?)?);
    if object.kind() != "object" { return None; }
    let mut seen = HashSet::new();
    for property in children(object) {
        let (key, value) = match property.kind() {
            "shorthand_property_identifier" => (source(property, script).into(), property),
            "pair" => (key_name(property.child_by_field_name("key")?, script)?, unparen(property.child_by_field_name("value")?)),
            _ => return None,
        };
        let valid = match key.as_ref() {
            name if name == field => source(value, script) == source(first, script),
            "chars" => literal_string(value, script)?.is_empty(),
            "max_output_tokens" | "yield_time_ms" => matches!(value.kind(), "identifier" | "shorthand_property_identifier" | "number"),
            _ => false,
        };
        if !valid || !seen.insert(key) { return None; }
    }
    let polls = matches!(helper, Helper::Poll);
    (seen.contains(field) && polls == seen.contains("chars")
        && rest.iter().all(|statement| reports_result(*statement, script, polls))).then_some(helper)
}

/// 首条语句里等待的调用：`const r = await …`、`text((await …).output)`、`return await …` 等。
fn awaited_call<'t>(statement: Node<'t>, script: &str) -> Option<Node<'t>> {
    let mut node = match statement.kind() {
        "lexical_declaration" | "variable_declaration" => {
            let declarator = only_child(statement)?;
            if declarator.child_by_field_name("name")?.kind() != "identifier" { return None; }
            declarator.child_by_field_name("value")?
        }
        "expression_statement" | "return_statement" => only_child(statement)?,
        _ => statement,
    };
    loop {
        node = unparen(node);
        node = match node.kind() {
            "await_expression" => return only_child(node).map(unparen),
            "member_expression" => node.child_by_field_name("object")?,
            _ => sole_argument(node, "text", script)?,
        };
    }
}

/// 只输出结果的后续语句；轮询还可以把输出累积到状态里。
fn reports_result(statement: Node<'_>, script: &str, polls: bool) -> bool {
    let Some(value) = only_child(statement).map(unparen) else { return false };
    if statement.kind() == "return_statement" && is_pure(value, script) {
        return true;
    }
    let callee = value.child_by_field_name("function").map(|function| source(function, script));
    matches!(statement.kind(), "expression_statement" | "return_statement")
        && value.kind() == "call_expression"
        && (callee == Some("text") || polls && callee == Some("store"))
        && arguments(value).is_some_and(|args| children(args).all(|arg| is_pure(arg, script)))
}

/// 只由变量、字面量和已存状态组成、没有副作用的表达式。
fn is_pure(root: Node<'_>, script: &str) -> bool {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "identifier" | "property_identifier" | "member_expression" | "optional_chain" | "binary_expression"
            | "ternary_expression" | "parenthesized_expression" | "arguments" | "string" | "string_fragment"
            | "escape_sequence" | "template_string" | "template_substitution" | "number" | "true" | "false"
            | "null" | "undefined" => {}
            "call_expression" if node.child_by_field_name("function")
                .is_some_and(|function| matches!(source(function, script), "load" | "JSON.stringify")) => {}
            _ => return false,
        }
        pending.extend(children(node));
    }
    true
}
