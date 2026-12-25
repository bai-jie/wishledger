// 在沙箱的子进程里运行，前面已经加载了 TypeScript 编译器（全局变量 ts）。
// 输入：{ source, declarations, libs: { 文件名: 内容 }, permissions: { 能力: 权限名 或 null } }
// 输出：{ problems: [文字], used: [用到的权限], dynamic: 有没有用变量当能力名 }
globalThis.__check = (text) => {
  const input = JSON.parse(text);
  const MAX_PROBLEMS = 30;
  const files = new Map([
    ["/main.ts", input.source],
    ["/wishledger.d.ts", input.declarations],
    // 默认导出要能当 actor 用
    ["/entry.ts", 'import main from "./main";\nconst actor: Actor = main;\nvoid actor;\n'],
  ]);
  const options = {
    target: ts.ScriptTarget.ES2023,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    moduleDetection: ts.ModuleDetectionKind.Force,
    lib: Object.keys(input.libs),
    types: [],
    strict: true,
    noEmit: true,
    noImplicitReturns: true,
    noFallthroughCasesInSwitch: true,
    useUnknownInCatchVariables: true,
    skipLibCheck: true,
    skipDefaultLibCheck: true,
  };
  const read = (name) => {
    if (files.has(name)) return files.get(name);
    // 库文件里引用的、我们没带的部分（如 Intl）当作空的
    if (name.startsWith("/lib/")) return input.libs[name.slice(5)] ?? "";
    return undefined;
  };
  const host = {
    getSourceFile: (name, version) => {
      const t = read(name);
      return t === undefined ? undefined : ts.createSourceFile(name, t, version, true);
    },
    getDefaultLibFileName: () => "/lib/lib.d.ts",
    getDefaultLibLocation: () => "/lib",
    writeFile: () => {},
    getCurrentDirectory: () => "/",
    getCanonicalFileName: (f) => f,
    useCaseSensitiveFileNames: () => true,
    getNewLine: () => "\n",
    fileExists: (f) => read(f) !== undefined,
    readFile: read,
    directoryExists: (d) => d === "/" || d === "/lib",
    getDirectories: () => [],
  };
  const program = ts.createProgram({ rootNames: [...files.keys()], options, host });
  const main = program.getSourceFile("/main.ts");
  const problems = [];
  const FORGOT = "这里是一个 Promise，漏写了 await";
  const at = (pos) => {
    const p = main.getLineAndCharacterOfPosition(pos);
    return `main.ts:${p.line + 1}:${p.character + 1}`;
  };
  const reported = new Set();
  const report = (node, message) => {
    const start = node.getStart(main);
    if (reported.has(start)) return;
    reported.add(start);
    problems.push([start, `${at(start)} ${message}`]);
  };

  const syntax = program.getSyntacticDiagnostics(main);
  const found = syntax.length ? syntax : [
    ...program.getOptionsDiagnostics(),
    ...program.getGlobalDiagnostics(),
    ...program.getSemanticDiagnostics(main),
    ...program.getSemanticDiagnostics(program.getSourceFile("/entry.ts")),
  ];
  for (const d of found) {
    const message = ts.flattenDiagnosticMessageText(d.messageText, "\n  ");
    const inMain = d.file === main && d.start !== undefined;
    if (inMain) reported.add(d.start);
    // 2801：把 Promise 当条件用。原文没有说怎么改
    const text = d.code === 2801 ? FORGOT : `${message}（TS${d.code}）`;
    problems.push([inMain ? d.start : -1, `${inMain ? at(d.start) : "默认导出不能当 actor："} ${text}`]);
  }
  const used = new Set();
  let dynamic = false;
  const done = () => {
    problems.sort((a, b) => a[0] - b[0]);
    const out = problems.slice(0, MAX_PROBLEMS).map((p) => p[1]);
    if (problems.length > MAX_PROBLEMS) out.push(`还有 ${problems.length - MAX_PROBLEMS} 个问题没有列出`);
    return JSON.stringify({ problems: out, used: [...used].sort(), dynamic });
  };
  if (syntax.length) return done();

  // 跳过检查的注释会让上面的检查落空
  for (const m of input.source.matchAll(/@ts-(nocheck|ignore|expect-error)\b/g)) {
    problems.push([m.index, `${at(m.index)} 不能用 @ts-${m[1]} 跳过类型检查`]);
  }

  const checker = program.getTypeChecker();
  const K = ts.SyntaxKind;
  const F = ts.TypeFlags;
  /** 是 Promise（或含有 Promise 的联合类型、数组）。 */
  const isPromise = (type, depth = 0) => {
    if (depth > 3 || type.flags & (F.Any | F.Unknown | F.Never)) return false;
    if (type.isUnionOrIntersection()) return type.types.some((t) => isPromise(t, depth + 1));
    if (checker.isArrayType(type) || checker.isTupleType(type)) {
      return checker.getTypeArguments(type).some((t) => isPromise(t, depth + 1));
    }
    const then = type.getProperty("then");
    return !!then && checker.getTypeOfSymbol(then).getCallSignatures().length > 0;
  };
  const typeOf = (node) => checker.getTypeAtLocation(node);
  const unwrap = (e) => {
    while (ts.isParenthesizedExpression(e) || ts.isVoidExpression(e) || ts.isAsExpression(e)
      || ts.isNonNullExpression(e) || ts.isSatisfiesExpression(e)) e = e.expression;
    return e;
  };
  /** 作为语句单独出现、结果被丢掉的表达式。 */
  const dropped = (e) => {
    e = unwrap(e);
    if (ts.isConditionalExpression(e)) { dropped(e.whenTrue); dropped(e.whenFalse); return; }
    if (ts.isBinaryExpression(e)) {
      const op = e.operatorToken.kind;
      if (op === K.CommaToken) { dropped(e.left); dropped(e.right); return; }
      if (op === K.AmpersandAmpersandToken || op === K.BarBarToken || op === K.QuestionQuestionToken) {
        dropped(e.right);
        return;
      }
      // 赋值：之后可能再 await
      if (op >= K.FirstAssignment && op <= K.LastAssignment) return;
    }
    if (isPromise(typeOf(e))) report(e, FORGOT);
  };
  /** 拿 Promise 当普通值用。 */
  const value = (e) => { if (isPromise(typeOf(e))) report(e, FORGOT); };
  const returnsPromise = (t) => t.getCallSignatures().some((s) => isPromise(checker.getReturnTypeOfSignature(s)));
  const returnsVoid = (t) => {
    const all = (t.isUnion() ? t.types : [t]).flatMap((x) => x.getCallSignatures());
    return all.length > 0 && all.every((s) => checker.getReturnTypeOfSignature(s).flags & F.Void);
  };
  /** 全局名字，没有被代码里的同名变量遮住。 */
  const isGlobal = (id) => {
    const s = checker.getSymbolAtLocation(id);
    return !!s && !!s.declarations && s.declarations.every((d) => d.getSourceFile() !== main);
  };
  const global = (e, name) => ts.isIdentifier(e) && e.text === name && isGlobal(e);
  const member = (e, object, name) =>
    ts.isPropertyAccessExpression(e) && e.name.text === name && global(e.expression, object);
  const spaces = new Set(Object.keys(input.permissions).filter((n) => n.includes(".")).map((n) => n.split(".")[0]));
  const use = (capability) => {
    if (!Object.hasOwn(input.permissions, capability)) {
      // 其他应用实现的能力：权限名就是能力名
      used.add(capability);
      return;
    }
    const p = input.permissions[capability];
    if (p !== null) used.add(p);
  };

  const refers = new Map();
  const promises = [];
  const visit = (node) => {
    if (ts.isIdentifier(node)) {
      const s = ts.isShorthandPropertyAssignment(node.parent)
        ? checker.getShorthandAssignmentValueSymbol(node.parent)
        : checker.getSymbolAtLocation(node);
      if (s) refers.set(s, (refers.get(s) ?? 0) + 1);
      if (node.text === "Intl" && isGlobal(node)) report(node, "沙箱里没有 Intl");
      if (isGlobal(node)) {
        if (Object.hasOwn(input.permissions, node.text)) use(node.text);
        // 把 fs 这样的整个拿去用，看不出用了哪一种
        else if (spaces.has(node.text) && !ts.isPropertyAccessExpression(node.parent)) dynamic = true;
        else if (node.text === "globalThis") dynamic = true;
      }
      if (node.text === "request" && isGlobal(node)) {
        const call = node.parent;
        const name = ts.isCallExpression(call) && call.expression === node && call.arguments[0];
        if (name && ts.isStringLiteralLike(name)) use(name.text);
        else dynamic = true;
      }
    }
    if (ts.isPropertyAccessExpression(node) && ts.isIdentifier(node.expression)) {
      const name = `${node.expression.text}.${node.name.text}`;
      if (Object.hasOwn(input.permissions, name) && isGlobal(node.expression)) use(name);
    }
    if (ts.isExpressionStatement(node)) dropped(node.expression);
    if (ts.isTemplateSpan(node)) value(node.expression);
    if (ts.isPrefixUnaryExpression(node) && node.operator === K.ExclamationToken) value(node.operand);
    if (ts.isBinaryExpression(node)) {
      const op = node.operatorToken.kind;
      const plain = [K.PlusToken, K.EqualsEqualsToken, K.EqualsEqualsEqualsToken, K.ExclamationEqualsToken,
        K.ExclamationEqualsEqualsToken, K.AmpersandAmpersandToken, K.BarBarToken];
      if (plain.includes(op)) {
        value(node.left);
        if (op !== K.AmpersandAmpersandToken && op !== K.BarBarToken) value(node.right);
      }
    }
    if ((ts.isIfStatement(node) || ts.isWhileStatement(node) || ts.isDoStatement(node))) value(node.expression);
    if (ts.isConditionalExpression(node)) value(node.condition);
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && isPromise(typeOf(node.name))) {
      promises.push(node.name);
    }
    if (ts.isCallExpression(node)) {
      const json = member(node.expression, "JSON", "stringify");
      const string = global(node.expression, "String");
      const log = ts.isPropertyAccessExpression(node.expression) && global(node.expression.expression, "console");
      for (const a of node.arguments) {
        if (json || string || log) value(a);
        const method = ts.isPropertyAccessExpression(node.expression) && node.expression.name.text;
        if (["filter", "some", "every", "find", "findIndex", "sort"].includes(method)
          && checker.isArrayType(typeOf(node.expression.expression)) && returnsPromise(typeOf(a))) {
          report(a, `${method} 不会等 async 函数，条件总是成立；先用 for…of 加 await 算好`);
        }
        // forEach(async …) 之类：没有人等它
        const want = checker.getContextualType(a);
        if (want && returnsVoid(want) && returnsPromise(typeOf(a))) {
          report(a, "这里不会等 async 函数做完；改用 for…of 加 await");
        }
      }
      if (member(node.expression, "Date", "now")) report(node, "沙箱里没有时钟，用 (await time.now()).unix_ms");
      if (global(node.expression, "Date")) report(node, "沙箱里没有时钟，用 await time.now()");
      if (member(node.expression, "Math", "random")) report(node, "沙箱里没有随机数，用 await random.bytes()");
    }
    if (ts.isNewExpression(node) && global(node.expression, "Date") && !node.arguments?.length) {
      report(node, "沙箱里没有时钟，用 new Date((await time.now()).unix_ms)");
    }
    ts.forEachChild(node, visit);
  };
  ts.forEachChild(main, visit);
  for (const name of promises) {
    if ((refers.get(checker.getSymbolAtLocation(name)) ?? 0) <= 1) {
      report(name, "这个 Promise 之后没有用到，漏写了 await");
    }
  }
  return done();
};
