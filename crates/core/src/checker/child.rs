//! 子进程里的一侧：用 tsrs 检查类型，再走一遍语法树做编译器不管的检查。
//!
//! 不用文件、网络和线程，以后可以原样编译成 WASM。

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::SystemTime,
};

use tsrs_ast::{self as ast, Diagnostic, Kind, Node, SourceFile, Symbol};
use tsrs_checker::{Checker, Context, ContextFlags, SignatureKind, Type, TypeFlags};
use tsrs_compiler::{ProgramOptions, new_compiler_host, new_program};
use tsrs_core::{
    CompilerOptions, ModuleDetectionKind, ModuleKind, ModuleResolutionKind, P, ScriptTarget,
    Tristate, tspath::ComparePathsOptions,
};
use tsrs_vfs::{Entries, FS, FileInfo, bundled};

use super::{CheckJob, Output};

const MAX_PROBLEMS: usize = 30;
const FORGOT: &str = "这里是一个 Promise，漏写了 await";
/// 原文没有说怎么改
const CIRCULAR: &str = "\n常见于循环里用到上一次的结果；给它写上类型，\
    如 const r: Awaited<ReturnType<typeof state.list>> = …";
/// 能用的标准库声明。没有 DOM、Intl 等沙箱里没有的东西。
const LIBS: &[&str] = &[
    "es5",
    "es2015.core",
    "es2015.collection",
    "es2015.generator",
    "es2015.iterable",
    "es2015.promise",
    "es2015.proxy",
    "es2015.reflect",
    "es2015.symbol",
    "es2015.symbol.wellknown",
    "es2016.array.include",
    "es2017.object",
    "es2017.string",
    "es2017.date",
    "es2018.asyncgenerator",
    "es2018.asynciterable",
    "es2018.promise",
    "es2018.regexp",
    "es2019.array",
    "es2019.object",
    "es2019.string",
    "es2019.symbol",
    "es2020.string",
    "es2020.promise",
    "es2020.symbol.wellknown",
    "es2020.number",
    "es2021.promise",
    "es2021.string",
    "es2022.array",
    "es2022.error",
    "es2022.object",
    "es2022.string",
    "es2022.regexp",
    "es2023.array",
    "es2023.collection",
];

/// 只有给定几个文件的只读文件系统。没带的库文件当作空的。
struct Files(HashMap<&'static str, String>);
impl Files {
    fn get(&self, path: &str) -> Option<String> {
        if let Some(name) = path.strip_prefix("bundled:///libs/") {
            let ours = name
                .strip_prefix("lib.")
                .and_then(|n| n.strip_suffix(".d.ts"))
                .is_some_and(|n| LIBS.contains(&n));
            let text = bundled::embedded_file(path)?;
            return Some(if ours { text.into() } else { String::new() });
        }
        self.0.get(path).cloned()
    }
}
impl FS for Files {
    fn use_case_sensitive_file_names(&self) -> bool {
        true
    }
    fn file_exists(&self, path: &str) -> bool {
        self.get(path).is_some()
    }
    fn read_file(&self, path: &str) -> Option<String> {
        self.get(path)
    }
    fn write_file(&self, _: &str, _: &str) -> Result<(), String> {
        Err("只读".into())
    }
    fn append_file(&self, _: &str, _: &str) -> Result<(), String> {
        Err("只读".into())
    }
    fn remove(&self, _: &str) -> Result<(), String> {
        Err("只读".into())
    }
    fn chtimes(&self, _: &str, _: SystemTime, _: SystemTime) -> Result<(), String> {
        Err("只读".into())
    }
    fn directory_exists(&self, path: &str) -> bool {
        matches!(path, "/" | "bundled:///libs")
    }
    fn get_accessible_entries(&self, _: &str) -> Entries {
        Entries::default()
    }
    fn stat(&self, _: &str) -> Option<FileInfo> {
        None
    }
    fn realpath(&self, path: &str) -> String {
        path.into()
    }
}

fn options() -> CompilerOptions {
    let yes = Tristate::True;
    CompilerOptions {
        target: ScriptTarget::ES2023,
        module: ModuleKind::ES_NEXT,
        module_resolution: ModuleResolutionKind::BUNDLER,
        module_detection: ModuleDetectionKind::Force,
        lib: Some(LIBS.iter().map(|l| format!("lib.{l}.d.ts")).collect()),
        types: Some(vec![]),
        strict: yes,
        no_emit: yes,
        no_implicit_returns: yes,
        no_fallthrough_cases_in_switch: yes,
        use_unknown_in_catch_variables: yes,
        skip_lib_check: yes,
        skip_default_lib_check: yes,
        single_threaded: yes,
        ..Default::default()
    }
}

pub(super) fn check(job: &CheckJob) -> Result<Output, String> {
    let files = Files(HashMap::from([
        ("/main.ts", job.source.clone()),
        ("/wishledger.d.ts", job.declarations.clone()),
        ("/entry.ts", job.entry.clone()),
    ]));
    let roots = ["/main.ts", "/wishledger.d.ts", "/entry.ts"];
    let config = tsrs_tsoptions::new_parsed_command_line(
        P::new(options()),
        roots.map(String::from).to_vec(),
        vec![],
        ComparePathsOptions {
            use_case_sensitive_file_names: true,
            current_directory: "/".into(),
        },
    );
    let host = new_compiler_host("/", Arc::new(files), &bundled::lib_path(), None, None, None);
    let mut opts = ProgramOptions::new(P::new(config), host);
    opts.single_threaded = Tristate::True;
    let ctx = Context::background();
    let program = new_program(&ctx, opts).map_err(|e| e.to_string())?;
    let main = program.get_source_file("/main.ts").ok_or("没有 main.ts")?;
    let entry = program
        .get_source_file("/entry.ts")
        .ok_or("没有 entry.ts")?;

    let mut w = Walk {
        job,
        main,
        problems: vec![],
        reported: HashSet::new(),
        used: BTreeSet::new(),
        dynamic: false,
        pictures: false,
        refers: HashMap::new(),
        promises: vec![],
    };
    let syntax = program.get_syntactic_diagnostics(&ctx, Some(main));
    if !syntax.is_empty() {
        syntax.iter().for_each(|d| w.diagnostic(*d, None));
        return Ok(w.done());
    }
    let mut found = program.get_options_diagnostics();
    found.extend(program.get_global_diagnostics(&ctx));
    found.extend(program.get_semantic_diagnostics(&ctx, Some(main)));
    found.extend(program.get_semantic_diagnostics(&ctx, Some(entry)));
    let mut checker = program.get_type_checker(&ctx);
    let c: &mut Checker = &mut checker;
    for d in found {
        let hint = interface_hint(c, main, d);
        w.diagnostic(d, hint);
    }

    // 跳过检查的注释会让上面的检查落空
    for (at, _) in job.source.match_indices("@ts-") {
        let word = &job.source[at + 4..];
        for name in ["nocheck", "ignore", "expect-error"] {
            let rest = word.strip_prefix(name);
            if rest.is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
            {
                let text = format!("不能用 @ts-{name} 跳过类型检查");
                let place = w.at(at as u32);
                w.problems.push((at as i64, format!("{place} {text}")));
            }
        }
    }

    main.as_node().for_each_child(&mut |n| {
        w.visit(c, n);
        false
    });
    for name in std::mem::take(&mut w.promises) {
        let s = c.get_symbol_at_location_exported(name);
        if s.is_none_or(|s| w.refers.get(&key(s)).copied().unwrap_or(0) <= 1) {
            w.report(name, "这个 Promise 之后没有用到，漏写了 await");
        }
    }
    Ok(w.done())
}

/// 同一个符号总是同一个地址：都在 tsrs 的内存区里，进程结束前不释放。
fn key(s: P<Symbol>) -> usize {
    std::ptr::from_ref::<Symbol>(&s) as usize
}

fn message(d: P<Diagnostic>) -> String {
    let mut text = Vec::new();
    tsrs_compiler::diagnosticwriter::write_flattened_diagnostic_message(&mut text, d, "\n");
    String::from_utf8_lossy(&text).into_owned()
}

/// 把 `interface` 声明的数据当 `JsonValue` 存或读：原文没有说改成 `type` 就行。
/// 只在有问题的那个值的类型里确实找到了这样的 `interface` 时才说。
fn interface_hint(c: &mut Checker, main: P<SourceFile>, d: P<Diagnostic>) -> Option<String> {
    // 不能赋给、不能当参数；不能断言
    if !matches!(d.code(), 2322 | 2345 | 2352)
        || d.file().is_none_or(|f| f.file_name() != "/main.ts")
    {
        return None;
    }
    let text = message(d);
    if !text.contains("JsonValue") {
        return None;
    }
    let mut types = vec![];
    source_types(c, main, main.as_node(), (d.pos()?, d.end()?), &mut types);
    let (mut names, mut seen) = (vec![], HashSet::new());
    for t in types {
        find_interfaces(c, t, &mut seen, &mut names);
    }
    // 断言的原文不说是哪一个；另外两种会点名，不是它就是别的地方错了
    let blamed = |n: &&String| {
        let missing = format!("Index signature for type 'string' is missing in type '{n}");
        d.code() == 2352
            || (text.match_indices(&missing))
                .any(|(i, _)| text[i + missing.len()..].starts_with(['\'', '<']))
    };
    let name = names.iter().find(blamed)?;
    Some(format!(
        "\n{name} 是用 interface 声明的，不能当 JsonValue 用；改成 type {name} = {{ … }}"
    ))
}

/// 报错的位置上，被赋值、传参或断言的那个值的类型。
fn source_types(
    c: &mut Checker,
    main: P<SourceFile>,
    node: P<Node>,
    (pos, end): (u32, u32),
    out: &mut Vec<P<Type>>,
) {
    node.for_each_child(&mut |n| {
        if n.pos() > pos.into() || n.end() < end.into() {
            return false;
        }
        // return 只标这一个词
        let here = (n.end() == end.into() || n.kind() == Kind::ReturnStatement)
            && tsrs_scanner::get_token_pos_of_node(n, main, false) == pos;
        if here && let Some(e) = source_of(n) {
            out.push(c.get_type_at_location(e));
            if let Kind::AsExpression = n.kind() {
                out.push(c.get_type_at_location(n));
            }
        }
        source_types(c, main, n, (pos, end), out);
        false
    });
}
/// 报错常标在变量名、属性名、等号左边上，要看的是赋给它的值。
fn source_of(n: P<Node>) -> Option<P<Node>> {
    if matches!(n.kind(), Kind::AsExpression | Kind::ReturnStatement) {
        return n.expression();
    }
    let parent = n.parent()?;
    match parent.kind() {
        Kind::PropertyAssignment | Kind::VariableDeclaration if parent.name() == Some(n) => {
            parent.initializer()
        }
        Kind::BinaryExpression => {
            let x = parent.as_binary_expression();
            let assigned = ast::is_assignment_operator(x.operator_token().kind());
            Some(if assigned { x.right.get() } else { n })
        }
        _ => Some(n),
    }
}

/// 类型里用到的、main.ts 里用 `interface` 声明的类型的名字。
fn find_interfaces(
    c: &mut Checker,
    t: P<Type>,
    seen: &mut HashSet<usize>,
    names: &mut Vec<String>,
) {
    let id = std::ptr::from_ref::<Type>(&t) as usize;
    if seen.len() > 200 || !seen.insert(id) {
        return;
    }
    let mut inner: Vec<P<Type>> = vec![];
    if t.flags().intersects(TypeFlags::UnionOrIntersection) {
        inner.extend(t.types());
    } else if !t.flags().intersects(TypeFlags::Object) {
        return;
    } else if c.is_array_type_exported(t) || tsrs_checker::is_tuple_type_exported(t) {
        inner.extend(c.get_type_arguments_exported(t));
    } else {
        let index = c.get_index_infos_of_type_exported(t);
        for d in t.symbol().iter().flat_map(|s| s.declarations()) {
            let ours =
                ast::get_source_file_of_node(*d).is_some_and(|f| f.file_name() == "/main.ts");
            match d.kind() {
                Kind::InterfaceDeclaration if ours && index.is_empty() => {
                    names.push(d.name().unwrap().text().to_string());
                }
                Kind::InterfaceDeclaration if ours => {}
                // Date、Map 这类标准库里的，和类，改成 type 也没有用
                Kind::InterfaceDeclaration | Kind::ClassDeclaration => return,
                _ => {}
            }
        }
        inner.extend(index.iter().filter_map(|i| i.value_type.get()));
        for p in c.get_properties_of_type_exported(t).iter().copied() {
            inner.push(c.get_type_of_symbol_exported(p));
        }
    }
    for t in inner {
        find_interfaces(c, t, seen, names);
    }
}

/// 走语法树时收集的内容。
struct Walk<'a> {
    job: &'a CheckJob,
    main: P<SourceFile>,
    problems: Vec<(i64, String)>,
    reported: HashSet<u32>,
    used: BTreeSet<String>,
    dynamic: bool,
    pictures: bool,
    refers: HashMap<usize, usize>,
    promises: Vec<P<Node>>,
}

/// 是 Promise（或含有 Promise 的联合类型、数组）。
fn is_promise(c: &mut Checker, t: P<Type>, depth: usize) -> bool {
    if depth > 3
        || t.flags()
            .intersects(TypeFlags::Any | TypeFlags::Unknown | TypeFlags::Never)
    {
        return false;
    }
    if t.flags().intersects(TypeFlags::UnionOrIntersection) {
        return t.types().iter().any(|t| is_promise(c, *t, depth + 1));
    }
    if c.is_array_type_exported(t) || tsrs_checker::is_tuple_type_exported(t) {
        return c
            .get_type_arguments_exported(t)
            .iter()
            .any(|t| is_promise(c, *t, depth + 1));
    }
    let Some(then) = c.get_property_of_type_exported(t, "then") else {
        return false;
    };
    let then = c.get_type_of_symbol_exported(then);
    !c.get_call_signatures(then).is_empty()
}

/// 是返回 Promise 的函数。
fn returns_promise(c: &mut Checker, node: P<Node>) -> bool {
    let t = c.get_type_at_location(node);
    c.get_signatures_of_type_exported(t, SignatureKind::Call)
        .iter()
        .any(|s| {
            let r = c.get_return_type_of_signature_exported(*s);
            is_promise(c, r, 0)
        })
}

/// 是只返回 void 的函数。
fn returns_void(c: &mut Checker, t: P<Type>) -> bool {
    let types = if t.is_union() {
        t.types().to_vec()
    } else {
        vec![t]
    };
    let mut all = vec![];
    for t in types {
        all.extend_from_slice(c.get_signatures_of_type_exported(t, SignatureKind::Call));
    }
    !all.is_empty()
        && all.iter().all(|s| {
            c.get_return_type_of_signature_exported(*s)
                .flags()
                .intersects(TypeFlags::Void)
        })
}

/// 去掉括号、`void`、类型断言。
fn unwrap(mut e: P<Node>) -> P<Node> {
    while matches!(
        e.kind(),
        Kind::ParenthesizedExpression
            | Kind::VoidExpression
            | Kind::AsExpression
            | Kind::NonNullExpression
            | Kind::SatisfiesExpression
    ) {
        e = e.expression().unwrap();
    }
    e
}

impl Walk<'_> {
    fn at(&self, pos: u32) -> String {
        let (l, ch) = tsrs_scanner::get_ecma_line_and_utf16_character_of_position(&*self.main, pos);
        format!("main.ts:{}:{}", l + 1, usize::try_from(ch).unwrap_or(0) + 1)
    }
    fn done(mut self) -> Output {
        self.problems.sort_by_key(|p| p.0);
        let more = self.problems.len().saturating_sub(MAX_PROBLEMS);
        let mut problems: Vec<String> = self
            .problems
            .into_iter()
            .take(MAX_PROBLEMS)
            .map(|p| p.1)
            .collect();
        if more > 0 {
            problems.push(format!("还有 {more} 个问题没有列出"));
        }
        Output {
            problems,
            used: self.used,
            dynamic: self.dynamic,
            pictures: self.pictures,
            crashed: None,
        }
    }
    fn diagnostic(&mut self, d: P<Diagnostic>, hint: Option<String>) {
        let pos = d
            .pos()
            .filter(|_| d.file().is_some_and(|f| f.file_name() == "/main.ts"));
        // 2801：把 Promise 当条件用。原文没有说怎么改
        let text = match d.code() {
            2801 => FORGOT.into(),
            7022 => format!("{}（TS7022）{CIRCULAR}", message(d)),
            code => format!("{}（TS{code}）{}", message(d), hint.unwrap_or_default()),
        };
        match pos {
            Some(p) => {
                self.reported.insert(p);
                self.problems
                    .push((p.into(), format!("{} {text}", self.at(p))));
            }
            None => self
                .problems
                .push((-1, format!("导出的函数不能当 actor：{text}"))),
        }
    }
    fn report(&mut self, node: P<Node>, message: &str) {
        let start = tsrs_scanner::get_token_pos_of_node(node, self.main, false);
        if self.reported.insert(start) {
            self.problems
                .push((start.into(), format!("{} {message}", self.at(start))));
        }
    }
    /// 拿 Promise 当普通值用。
    fn value(&mut self, c: &mut Checker, e: P<Node>) {
        let t = c.get_type_at_location(e);
        if is_promise(c, t, 0) {
            self.report(e, FORGOT);
        }
    }
    /// 作为语句单独出现、结果被丢掉的表达式。
    fn dropped(&mut self, c: &mut Checker, e: P<Node>) {
        let e = unwrap(e);
        match e.kind() {
            Kind::ConditionalExpression => {
                let x = e.as_conditional_expression();
                self.dropped(c, x.when_true());
                self.dropped(c, x.when_false());
                return;
            }
            Kind::BinaryExpression => {
                let x = e.as_binary_expression();
                let op = x.operator_token().kind();
                match op {
                    Kind::CommaToken => {
                        self.dropped(c, x.left);
                        self.dropped(c, x.right.get());
                        return;
                    }
                    Kind::AmpersandAmpersandToken
                    | Kind::BarBarToken
                    | Kind::QuestionQuestionToken => {
                        self.dropped(c, x.right.get());
                        return;
                    }
                    // 赋值：之后可能再 await
                    _ if ast::is_assignment_operator(op) => return,
                    _ => {}
                }
            }
            _ => {}
        }
        self.value(c, e);
    }
    /// 全局名字，没有被代码里的同名变量遮住。
    fn is_global(&self, c: &mut Checker, id: P<Node>) -> bool {
        c.get_symbol_at_location_exported(id).is_some_and(|s| {
            s.declarations().iter().all(|d| {
                ast::get_source_file_of_node(*d).is_none_or(|f| f.file_name() != "/main.ts")
            })
        })
    }
    fn global(&self, c: &mut Checker, e: P<Node>, name: &str) -> bool {
        e.kind() == Kind::Identifier && e.text() == name && self.is_global(c, e)
    }
    fn member(&self, c: &mut Checker, e: P<Node>, object: &str, name: &str) -> bool {
        e.kind() == Kind::PropertyAccessExpression
            && e.name().is_some_and(|n| n.text() == name)
            && self.global(c, e.expression().unwrap(), object)
    }
    fn use_(&mut self, capability: &str) {
        match self.job.permissions.get(capability) {
            // 其他应用实现的能力：权限名就是能力名
            None => _ = self.used.insert(capability.into()),
            Some(Some(p)) => _ = self.used.insert(p.clone()),
            Some(None) => {}
        }
    }

    fn visit(&mut self, c: &mut Checker, node: P<Node>) {
        match node.kind() {
            Kind::Identifier => self.identifier(c, node),
            Kind::PropertyAccessExpression => {
                let e = node.expression().unwrap();
                if e.kind() == Kind::Identifier {
                    let name = format!("{}.{}", e.text(), node.name().unwrap().text());
                    if self.job.permissions.contains_key(&name) && self.is_global(c, e) {
                        self.use_(&name);
                    }
                }
            }
            Kind::ExpressionStatement => self.dropped(c, node.expression().unwrap()),
            Kind::TemplateSpan | Kind::IfStatement | Kind::WhileStatement | Kind::DoStatement => {
                self.value(c, node.expression().unwrap())
            }
            Kind::ConditionalExpression => {
                self.value(c, node.as_conditional_expression().condition());
            }
            Kind::PrefixUnaryExpression => {
                let x = node.as_prefix_unary_expression();
                if x.operator == Kind::ExclamationToken {
                    self.value(c, x.operand);
                }
            }
            Kind::BinaryExpression => {
                let x = node.as_binary_expression();
                match x.operator_token().kind() {
                    Kind::PlusToken
                    | Kind::EqualsEqualsToken
                    | Kind::EqualsEqualsEqualsToken
                    | Kind::ExclamationEqualsToken
                    | Kind::ExclamationEqualsEqualsToken => {
                        self.value(c, x.left);
                        self.value(c, x.right.get());
                    }
                    Kind::AmpersandAmpersandToken | Kind::BarBarToken => self.value(c, x.left),
                    _ => {}
                }
            }
            Kind::VariableDeclaration => {
                let name = node.name().unwrap();
                if name.kind() == Kind::Identifier {
                    let t = c.get_type_at_location(name);
                    if is_promise(c, t, 0) {
                        self.promises.push(name);
                    }
                }
            }
            // 部件写 `type: "image"`，列表的条目写 `image`，画布写 `images`
            Kind::PropertyAssignment | Kind::ShorthandPropertyAssignment => {
                let name = node.name().unwrap();
                let named = |want| {
                    (name.kind() == Kind::Identifier || ast::is_string_literal_like(name))
                        && name.text() == want
                };
                self.pictures |= named("image")
                    || named("images")
                    || (named("type")
                        && node.kind() == Kind::PropertyAssignment
                        && node.initializer().is_some_and(|v| {
                            let v = unwrap(v);
                            ast::is_string_literal_like(v) && v.text() == "image"
                        }));
            }
            Kind::CallExpression => self.call(c, node),
            Kind::NewExpression => {
                let e = node.expression().unwrap();
                if node.arguments().is_empty() && self.global(c, e, "Date") {
                    self.report(
                        node,
                        "沙箱里没有时钟，用 new Date((await time.now()).unix_ms)",
                    );
                }
            }
            _ => {}
        }
        node.for_each_child(&mut |n| {
            self.visit(c, n);
            false
        });
    }

    fn identifier(&mut self, c: &mut Checker, node: P<Node>) {
        let parent = node.parent().unwrap();
        let s = if parent.kind() == Kind::ShorthandPropertyAssignment {
            c.get_shorthand_assignment_value_symbol(Some(parent))
        } else {
            c.get_symbol_at_location_exported(node)
        };
        if let Some(s) = s {
            *self.refers.entry(key(s)).or_default() += 1;
        }
        let text = node.text();
        if !self.is_global(c, node) {
            return;
        }
        if text == "Intl" {
            self.report(node, "沙箱里没有 Intl");
        }
        let space = |n: &String| n.split_once('.').is_some_and(|(s, _)| s == text);
        if self.job.permissions.contains_key(text) {
            self.use_(text);
        } else if text == "globalThis"
            // 把 fs 这样的整个拿去用，看不出用了哪一种
            || (parent.kind() != Kind::PropertyAccessExpression
                && self.job.permissions.keys().any(space))
        {
            self.dynamic = true;
        }
        if text == "request" {
            let first = (parent.kind() == Kind::CallExpression
                && parent.expression() == Some(node))
            .then(|| parent.arguments().first().copied())
            .flatten();
            match first {
                Some(a) if ast::is_string_literal_like(a) => self.use_(a.text()),
                _ => self.dynamic = true,
            }
        }
    }

    fn call(&mut self, c: &mut Checker, node: P<Node>) {
        let f = node.expression().unwrap();
        let access = f.kind() == Kind::PropertyAccessExpression;
        let plain = self.member(c, f, "JSON", "stringify")
            || self.global(c, f, "String")
            || (access && self.global(c, f.expression().unwrap(), "console"));
        for a in node.arguments().iter().copied() {
            if plain {
                self.value(c, a);
            }
            if access {
                let method = f.name().unwrap().text();
                let of = c.get_type_at_location(f.expression().unwrap());
                if ["filter", "some", "every", "find", "findIndex", "sort"].contains(&method)
                    && c.is_array_type_exported(of)
                    && returns_promise(c, a)
                {
                    self.report(
                        a,
                        &format!(
                            "{method} 不会等 async 函数，条件总是成立；先用 for…of 加 await 算好"
                        ),
                    );
                }
            }
            // forEach(async …) 之类：没有人等它
            if let Some(want) = c.get_contextual_type_exported(a, ContextFlags::None)
                && returns_void(c, want)
                && returns_promise(c, a)
            {
                self.report(a, "这里不会等 async 函数做完；改用 for…of 加 await");
            }
        }
        if self.member(c, f, "Date", "now") {
            self.report(node, "沙箱里没有时钟，用 (await time.now()).unix_ms");
        }
        if self.global(c, f, "Date") {
            self.report(node, "沙箱里没有时钟，用 await time.now()");
        }
        if self.member(c, f, "Math", "random") {
            self.report(node, "沙箱里没有随机数，用 await random.bytes()");
        }
    }
}
