//! The names a package exports, read from its published files without running
//! them. Where that is not possible the answer is "incomplete", never a guess.

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Names {
    pub names: BTreeSet<String>,
    /// Whether these are certainly all names.
    pub complete: bool,
}

/// What one entry point (`.` or `./x`) offers.
#[derive(Clone, Debug)]
pub struct Entry {
    pub code: Option<Names>,
    pub types: Option<Names>,
}

impl Entry {
    /// `None` if the package has no such entry point.
    pub fn read(dir: &Path, sub: &str) -> Option<Entry> {
        let m: Value = serde_json::from_slice(&std::fs::read(dir.join("package.json")).ok()?).ok()?;
        let find = |conditions: &[&str], types: bool| target(&m, sub, conditions, types).and_then(|t| file(dir, &t, types));
        let module = find(&["import", "module", "node", "default"], false);
        let common = find(&["require", "node", "default"], false);
        let types = find(&["types", "import", "node", "default"], true)
            .filter(|p| is_types(p))
            .or_else(|| module.iter().chain(&common).find_map(|p| file(dir, &p.strip_prefix(dir).ok()?.to_string_lossy(), true).filter(|p| is_types(p))));
        if module.is_none() && common.is_none() && types.is_none() {
            return None;
        }
        let code = [module, common].into_iter().flatten().map(|p| names(&p)).reduce(|a, b| if a.complete { a } else { b });
        Some(Entry { code, types: types.map(|p| names(&p)) })
    }
    fn has(&self, name: &str) -> bool {
        [&self.code, &self.types].into_iter().flatten().any(|n| n.names.contains(name))
    }
    /// `Some(true)` only if `old` certainly had the name and `self` has not.
    pub fn removed(&self, old: &Entry, name: &str) -> Option<bool> {
        // `import x from` a CommonJS module gives all of its exports.
        let name = match name.strip_prefix("default.") {
            Some(n) if !old.code.as_ref().is_some_and(|c| c.names.contains("default")) => n,
            Some(_) => return None,
            None => name,
        };
        if self.has(name) {
            return Some(false);
        }
        let mut known = false;
        for (a, b) in [(&old.code, &self.code), (&old.types, &self.types)] {
            if a.as_ref().is_some_and(|a| a.names.contains(name)) {
                match b {
                    Some(b) if b.complete => return Some(true),
                    _ => known = true,
                }
            }
        }
        // If the old version certainly did not have it either, nothing changed.
        // `default` always exists for users of CommonJS.
        let certain = |n: &Option<Names>| n.as_ref().is_none_or(|n| n.complete);
        if known || (name != "default" && !(certain(&old.code) && certain(&old.types))) {
            None
        } else {
            Some(false)
        }
    }
}

fn is_types(p: &Path) -> bool {
    [".d.ts", ".d.mts", ".d.cts"].iter().any(|e| p.to_string_lossy().ends_with(e))
}

/// Look up an entry point in a `package.json`.
fn target(m: &Value, sub: &str, conditions: &[&str], types: bool) -> Option<String> {
    let exports = &m["exports"];
    if exports.is_null() {
        if sub != "." {
            return Some(sub.into());
        }
        let keys: &[&str] = if types { &["types", "typings"] } else if conditions.contains(&"import") { &["module", "main"] } else { &["main"] };
        return Some(keys.iter().find_map(|k| m[*k].as_str()).unwrap_or("index").into());
    }
    let map = exports.as_object().filter(|o| o.keys().any(|k| k.starts_with('.')));
    let Some(map) = map else { return (sub == ".").then(|| choose(exports, conditions)).flatten() };
    if let Some(v) = map.get(sub) {
        return choose(v, conditions);
    }
    let best = map.iter().filter_map(|(k, v)| {
        let (a, b) = k.split_once('*')?;
        let mid = sub.strip_prefix(a)?.strip_suffix(b)?;
        Some((a.len(), mid, v))
    });
    let (_, mid, v) = best.max_by_key(|x| x.0)?;
    choose(v, conditions).map(|t| t.replace('*', mid))
}

fn choose(v: &Value, conditions: &[&str]) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|v| choose(v, conditions)),
        Value::Object(o) => o.iter().filter(|(k, _)| conditions.contains(&k.as_str())).find_map(|(_, v)| choose(v, conditions)),
        _ => None,
    }
}

/// The file a path without extension, or to a folder, stands for.
fn file(base: &Path, path: &str, types: bool) -> Option<PathBuf> {
    let p = crate::manifest::fsutil::normalize(&base.join(path));
    let text = p.to_string_lossy().into_owned();
    let mut tries = vec![];
    if types {
        // `./x.js` in a declaration file means `./x.d.ts`.
        for (js, ts) in [(".mjs", ".d.mts"), (".cjs", ".d.cts"), (".js", ".d.ts"), (".jsx", ".d.ts")] {
            tries.extend(text.strip_suffix(js).map(|s| format!("{s}{ts}")));
        }
        tries.extend([".d.ts", ".d.mts", ".d.cts", "/index.d.ts", "/index.d.mts", "/index.d.cts"].map(|e| format!("{text}{e}")));
    }
    tries.push(text.clone());
    tries.extend([".js", ".mjs", ".cjs", "/index.js", "/index.mjs", "/index.cjs"].map(|e| format!("{text}{e}")));
    tries.into_iter().map(PathBuf::from).find(|p| p.is_file())
}

fn names(entry: &Path) -> Names {
    let run = || {
        let mut out = Names { names: BTreeSet::new(), complete: true };
        collect(entry, &mut out, &mut HashSet::new(), true);
        out.complete &= !out.names.is_empty();
        out
    };
    // Bundles can be nested deeply, and parsing is recursive.
    let deep = std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(s, run).ok()?.join().ok());
    deep.unwrap_or(Names { names: BTreeSet::new(), complete: false })
}

fn collect(path: &Path, out: &mut Names, seen: &mut HashSet<PathBuf>, top: bool) {
    if !seen.insert(path.to_path_buf()) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        out.complete = false;
        return;
    };
    let types = is_types(path);
    let a = Allocator::default();
    let ty = if types { SourceType::d_ts() } else { SourceType::unambiguous().with_jsx(true) };
    let r = Parser::new(&a, &text, ty).parse();
    if r.panicked {
        out.complete = false;
        return;
    }
    let mut c = Collector { types, ..Default::default() };
    let is_module = r.program.body.iter().any(|s| s.is_module_declaration());
    if is_module {
        c.module(&r.program.body);
    } else if types {
        c.opaque = true;
    } else {
        c.visit_program(&r.program);
    }
    out.complete &= !c.opaque;
    out.names.extend(c.names.into_iter().filter(|n| n != "__esModule" && (top || !is_module || n != "default")));
    for f in c.follow {
        let next = path.parent().filter(|_| f.starts_with('.')).and_then(|d| file(d, &f, types));
        match next {
            Some(p) if p.extension().is_some_and(|e| e != "json" && e != "node") => collect(&p, out, seen, top && !is_module),
            _ => out.complete = false,
        }
    }
}

#[derive(Default)]
struct Collector {
    types: bool,
    names: BTreeSet<String>,
    /// Files whose exports are passed on.
    follow: Vec<String>,
    opaque: bool,
}

fn exports_object(e: &Expression) -> bool {
    match e {
        Expression::Identifier(i) => i.name == "exports",
        Expression::StaticMemberExpression(m) => m.property.name == "exports" && matches!(&m.object, Expression::Identifier(i) if i.name == "module"),
        _ => false,
    }
}

fn required<'b>(e: &'b Expression) -> Option<&'b str> {
    let Expression::CallExpression(c) = e else { return None };
    match (&c.callee, c.arguments.first().and_then(|a| a.as_expression())) {
        (Expression::Identifier(i), Some(Expression::StringLiteral(s))) if i.name == "require" => Some(&s.value),
        _ => None,
    }
}

impl Collector {
    fn add(&mut self, n: impl ToString) {
        self.names.insert(n.to_string());
    }
    fn pattern(&mut self, p: &BindingPattern) {
        match &p.kind {
            BindingPatternKind::BindingIdentifier(i) => self.add(i.name),
            BindingPatternKind::ObjectPattern(o) => o.properties.iter().for_each(|p| self.pattern(&p.value)),
            BindingPatternKind::ArrayPattern(a) => a.elements.iter().flatten().for_each(|p| self.pattern(p)),
            BindingPatternKind::AssignmentPattern(a) => self.pattern(&a.left),
        }
    }
    fn declaration(&mut self, d: &Declaration) {
        match d {
            Declaration::VariableDeclaration(v) => v.declarations.iter().for_each(|d| self.pattern(&d.id)),
            Declaration::TSModuleDeclaration(m) => {
                if let TSModuleDeclarationName::Identifier(i) = &m.id {
                    self.add(i.name);
                }
            }
            d => {
                if let Some(i) = d.id() {
                    self.add(i.name);
                }
            }
        }
    }
    fn module(&mut self, body: &[Statement]) {
        // Without an `export {}`, a declaration file exports all it declares.
        let all = self.types && !body.iter().any(|s| matches!(s, Statement::ExportNamedDeclaration(e) if e.declaration.is_none() && e.source.is_none()));
        for s in body {
            match s {
                Statement::ExportNamedDeclaration(e) => {
                    e.specifiers.iter().for_each(|s| self.add(s.exported.name()));
                    if let Some(d) = &e.declaration {
                        self.declaration(d);
                    }
                }
                Statement::ExportDefaultDeclaration(_) => self.add("default"),
                Statement::ExportAllDeclaration(e) => match &e.exported {
                    Some(n) => self.add(n.name()),
                    None => self.follow.push(e.source.value.to_string()),
                },
                // `export = x`: the members of x are beyond this analysis.
                Statement::TSExportAssignment(_) => self.opaque = true,
                s if all => {
                    if let Some(d) = s.as_declaration() {
                        self.declaration(d);
                    }
                }
                _ => {}
            }
        }
    }
    fn object(&mut self, o: &ObjectExpression) {
        for p in &o.properties {
            match p {
                ObjectPropertyKind::ObjectProperty(p) => match p.key.static_name() {
                    Some(n) => self.add(n),
                    None => self.opaque = true,
                },
                ObjectPropertyKind::SpreadProperty(s) => match required(&s.argument) {
                    Some(r) => self.follow.push(r.into()),
                    None => self.opaque = true,
                },
            }
        }
    }
}

/// CommonJS: the ways in which people and compilers write exports.
impl<'a> Visit<'a> for Collector {
    fn visit_assignment_expression(&mut self, a: &AssignmentExpression<'a>) {
        match &a.left {
            AssignmentTarget::StaticMemberExpression(m) if exports_object(&m.object) => self.add(m.property.name),
            AssignmentTarget::ComputedMemberExpression(m) if exports_object(&m.object) => match &m.expression {
                Expression::StringLiteral(s) => self.add(s.value),
                _ => self.opaque = true,
            },
            AssignmentTarget::StaticMemberExpression(m) if m.property.name == "exports" && matches!(&m.object, Expression::Identifier(i) if i.name == "module") => {
                match &a.right {
                    Expression::ObjectExpression(o) => self.object(o),
                    // esbuild; the names are in its `__export` call.
                    Expression::CallExpression(c) if matches!(&c.callee, Expression::Identifier(i) if i.name == "__toCommonJS") => {}
                    // `exports = module.exports = x` and `module.exports = exports.default`
                    r => match required(r) {
                        Some(f) => self.follow.push(f.into()),
                        None => self.opaque = true,
                    },
                }
            }
            _ => {}
        }
        walk::walk_assignment_expression(self, a);
    }
    fn visit_call_expression(&mut self, c: &CallExpression<'a>) {
        let arg = |i: usize| c.arguments.get(i).and_then(|a| a.as_expression());
        let name = match &c.callee {
            Expression::Identifier(i) => i.name.as_str(),
            Expression::StaticMemberExpression(m) => m.property.name.as_str(),
            _ => "",
        };
        match (name, arg(0), arg(1)) {
            ("defineProperty", Some(o), Some(Expression::StringLiteral(s))) if exports_object(o) => self.add(s.value),
            // `Symbol.toStringTag`
            ("defineProperty", Some(_), Some(Expression::StaticMemberExpression(_))) => {}
            ("defineProperty", Some(o), _) if exports_object(o) => self.opaque = true,
            ("__exportStar" | "__export" | "__reExport" | "_export" | "_export_star", Some(a), b) => match (required(a).or(b.and_then(required)), b) {
                (Some(f), _) => self.follow.push(f.into()),
                (None, Some(Expression::ObjectExpression(o))) => self.object(o),
                _ => self.opaque = true,
            },
            // `factory(exports)` and `Object.assign(module.exports, ...)`: the
            // names are given elsewhere, under another name.
            (_, _, _) if name != "defineProperty" && (0..c.arguments.len()).filter_map(arg).any(exports_object) => self.opaque = true,
            _ => {}
        }
        walk::walk_call_expression(self, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, text) in files {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        d
    }
    fn code(files: &[(&str, &str)]) -> (String, bool) {
        let n = Entry::read(package(files).path(), ".").unwrap().code.unwrap();
        (n.names.into_iter().collect::<Vec<_>>().join(" "), n.complete)
    }
    fn known(s: &str) -> (String, bool) {
        (s.into(), true)
    }

    #[test]
    fn modules() {
        let main = ("package.json", r#"{"exports": {".": {"types": "./i.d.ts", "import": "./i.mjs"}}}"#);
        let text = "export * from './b.mjs'\nexport const {a, x: [b]} = 1, c = 2\nexport function d() {}\nexport { e as f, g as default }\nexport * as h from 'other'";
        assert_eq!(code(&[main, ("i.mjs", text), ("b.mjs", "export class i {}\nexport default 1")]), known("a b c d default f h i"));
        assert!(!code(&[main, ("i.mjs", "export * from 'other'\nexport const a = 1")]).1);
    }

    #[test]
    fn common_js() {
        let main = ("package.json", r#"{"main": "lib"}"#);
        let one = |text: &str| code(&[main, ("lib/index.js", text), ("lib/b.js", "exports.b = 1; exports.default = 2")]);
        assert_eq!(one("exports.a = exports.c = void 0; Object.defineProperty(exports, 'd', {}); Object.defineProperty(exports, Symbol.toStringTag, {})"), known("a c d"));
        assert_eq!(one("_export(exports, { a: function () {} }); _export_star(require('./b'), exports)"), known("a b default"));
        assert_eq!(one("if (x) { module.exports = require('./b') } else { module.exports = require('./b.js') }"), known("b default"));
        assert_eq!(one("module.exports = { a, 'c': 1, d() {}, ...require('./b') }"), known("a b c d default"));
        assert_eq!(one("Object.defineProperty(exports, '__esModule', {}); tslib_1.__exportStar(require('./b'), exports); exports.a = 1"), known("a b default"));
        assert_eq!(one("__export(src_exports, { a: () => a }); module.exports = __toCommonJS(src_exports)"), known("a"));
        for unknown in ["module.exports = function () {}", "(function (f) { f(exports) })(g => { g.a = 1 })", "exports[k] = 1; exports.a = 1", ""] {
            assert!(!one(unknown).1, "{unknown}");
        }
    }

    #[test]
    fn declarations_and_removed_names() {
        let v = |js: &str, ts: &str| {
            let d = package(&[("package.json", r#"{"main": "i.js", "types": "i.d.ts"}"#), ("i.js", js), ("i.d.ts", ts)]);
            Entry::read(d.path(), ".").unwrap()
        };
        let old = v("exports.a = 1; exports.b = 1", "export type T = 1\nexport declare const a: 1, b: 1\ninterface U {}");
        assert_eq!(old.types.as_ref().unwrap().names.len(), 4);
        let new = v("exports.a = 1", "export declare const a: 1\nexport {}");
        let gone = |n: &str| new.removed(&old, n);
        assert_eq!((gone("a"), gone("b"), gone("T"), gone("never")), (Some(false), Some(true), Some(true), Some(false)));
        assert_eq!((gone("default.b"), gone("default.a")), (Some(true), Some(false)));
        // What cannot be read is not reported as removed.
        let opaque = v("module.exports = f()", "export = x");
        assert_eq!((opaque.removed(&old, "b"), old.removed(&opaque, "z"), old.removed(&opaque, "default")), (None, None, Some(false)));
    }

    #[test]
    fn entry_points() {
        let d = package(&[("package.json", r#"{"exports": {".": "./a.js", "./x/*": {"node": "./src/*.js"}, "./no": null}}"#), ("a.js", "exports.a = 1"), ("src/b.js", "exports.b = 1")]);
        let has = |s: &str| Entry::read(d.path(), s).is_some();
        assert!(has(".") && has("./x/b") && !has("./x/c") && !has("./no") && !has("./a.js"));
    }
}
