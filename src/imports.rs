//! Which packages the project's own source files import.

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::SourceType;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

const EXTENSIONS: [&str; 11] = ["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "vue", "svelte", "astro"];
/// Larger files are bundles, not sources.
const MAX_SIZE: u64 = 2 << 20;
const STACK: usize = 512 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub package: String,
    pub line: usize,
}

pub struct Source {
    pub path: PathBuf,
    /// `None` if the file could not be parsed.
    pub imports: Option<Vec<Import>>,
}

/// Read every source file below `root`, except what Git ignores, dependencies,
/// and folders for which `skip` is true.
pub fn scan(root: &Path, skip: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Vec<Source> {
    let mut files: Vec<PathBuf> = ignore::WalkBuilder::new(root)
        .require_git(false)
        .filter_entry(move |e| {
            let dir = e.file_type().is_some_and(|t| t.is_dir());
            !dir || (e.file_name() != "node_modules" && (e.depth() == 0 || !skip(e.path())))
        })
        .build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter(|e| e.path().extension().and_then(|x| x.to_str()).is_some_and(|x| EXTENSIONS.contains(&x)))
        .filter(|e| e.metadata().is_ok_and(|m| m.len() <= MAX_SIZE))
        .map(|e| e.into_path())
        .collect();
    files.sort();
    let one = |path: PathBuf| {
        let imports = std::fs::read(&path).ok().and_then(|b| read(&path, &String::from_utf8_lossy(&b)));
        Source { path, imports }
    };
    // Parsing is recursive, and generated code can be nested very deeply.
    match rayon::ThreadPoolBuilder::new().stack_size(STACK).build() {
        Ok(p) => p.install(|| files.into_par_iter().map(one).collect()),
        Err(_) => files.into_iter().map(one).collect(),
    }
}

fn read(path: &Path, text: &str) -> Option<Vec<Import>> {
    let ts = SourceType::ts();
    match path.extension()?.to_str()? {
        "vue" | "svelte" => scripts(text).into_iter().try_fold(vec![], |all, (at, s)| add(all, parse(s, ts)?, text, at)),
        "astro" => {
            let front = text.strip_prefix("---").and_then(|t| t.split_once("\n---")).map(|(f, _)| (3, f));
            front.into_iter().chain(scripts(text)).try_fold(vec![], |all, (at, s)| add(all, parse(s, ts)?, text, at))
        }
        "ts" | "mts" | "cts" => add(vec![], parse(text, ts)?, text, 0),
        "tsx" => add(vec![], parse(text, SourceType::tsx())?, text, 0),
        // Flow's annotations are mostly valid TypeScript.
        _ => add(vec![], parse(text, SourceType::unambiguous().with_jsx(true)).or_else(|| parse(text, SourceType::tsx()))?, text, 0),
    }
}

/// The contents of `<script>` elements, with their offsets.
fn scripts(text: &str) -> Vec<(usize, &str)> {
    let (mut out, mut at) = (vec![], 0);
    while let Some(i) = text[at..].find("<script") {
        let Some(open) = text[at + i..].find('>').map(|n| at + i + n + 1) else { break };
        let Some(len) = text[open..].find("</script") else { break };
        out.push((open, &text[open..open + len]));
        at = open + len;
    }
    out
}

fn add(mut all: Vec<Import>, found: Vec<(String, u32)>, text: &str, offset: usize) -> Option<Vec<Import>> {
    let line = |at: u32| text.as_bytes()[..offset + at as usize].iter().filter(|b| **b == b'\n').count() + 1;
    all.extend(found.into_iter().filter_map(|(s, at)| Some(Import { package: package_of(&s)?.to_string(), line: line(at) })));
    Some(all)
}

fn parse(text: &str, ty: SourceType) -> Option<Vec<(String, u32)>> {
    let a = Allocator::default();
    let r = Parser::new(&a, text, ty).parse();
    if r.panicked {
        return None;
    }
    let mut v = Finder::default();
    v.visit_program(&r.program);
    Some(v.found)
}

#[derive(Default)]
struct Finder {
    found: Vec<(String, u32)>,
    in_try: usize,
}

impl Finder {
    fn literal(&mut self, e: &Expression) {
        if let Expression::StringLiteral(s) = e {
            self.found.push((s.value.to_string(), s.span.start));
        }
    }
}

impl<'a> Visit<'a> for Finder {
    fn visit_import_declaration(&mut self, d: &ImportDeclaration<'a>) {
        self.found.push((d.source.value.to_string(), d.span.start));
    }
    fn visit_export_all_declaration(&mut self, d: &ExportAllDeclaration<'a>) {
        self.found.push((d.source.value.to_string(), d.span.start));
    }
    fn visit_export_named_declaration(&mut self, d: &ExportNamedDeclaration<'a>) {
        if let Some(s) = &d.source {
            self.found.push((s.value.to_string(), d.span.start));
        }
        walk::walk_export_named_declaration(self, d);
    }
    fn visit_import_expression(&mut self, e: &ImportExpression<'a>) {
        self.literal(&e.source);
        walk::walk_import_expression(self, e);
    }
    fn visit_ts_external_module_reference(&mut self, r: &TSExternalModuleReference<'a>) {
        self.found.push((r.expression.value.to_string(), r.span.start));
    }
    fn visit_ts_import_type(&mut self, t: &TSImportType<'a>) {
        self.found.push((t.source.value.to_string(), t.span.start));
        walk::walk_ts_import_type(self, t);
    }
    fn visit_call_expression(&mut self, c: &CallExpression<'a>) {
        let require = match &c.callee {
            Expression::Identifier(i) => i.name == "require",
            Expression::StaticMemberExpression(m) => {
                // With `paths`, it looks from another package on purpose.
                m.property.name == "resolve" && c.arguments.len() == 1 && matches!(&m.object, Expression::Identifier(i) if i.name == "require")
            }
            _ => false,
        };
        // `try { require("x") } catch {}` handles a missing package itself.
        if require && self.in_try == 0 {
            if let Some(e) = c.arguments.first().and_then(|a| a.as_expression()) {
                self.literal(e);
            }
        }
        walk::walk_call_expression(self, c);
    }
    fn visit_try_statement(&mut self, t: &TryStatement<'a>) {
        let guarded = t.handler.is_some() as usize;
        self.in_try += guarded;
        self.visit_block_statement(&t.block);
        self.in_try -= guarded;
        if let Some(h) = &t.handler {
            self.visit_catch_clause(h);
        }
        if let Some(f) = &t.finalizer {
            self.visit_block_statement(f);
        }
    }
}

/// The package a specifier refers to: `@s/a/b.js` is in `@s/a`. `None` for
/// files, URLs, aliases such as `@/x`, and modules that are part of Node.js.
fn package_of(spec: &str) -> Option<&str> {
    // `./x?raw` and `x?url` are bundler syntax, `a!b` are webpack loaders.
    let s = spec.split('?').next()?;
    if s.is_empty() || s.starts_with(['.', '/', '#', '~', '$']) || s.contains([':', '!', '\\', ' ']) || BUILTIN.contains(&s) {
        return None;
    }
    let mut ends = s.match_indices('/').map(|m| m.0);
    let end = if s.starts_with('@') { ends.next().filter(|i| *i > 1).and_then(|_| ends.next().or(Some(s.len())))? } else { ends.next().unwrap_or(s.len()) };
    let name = &s[..end];
    (!name.ends_with('/')).then_some(name)
}

/// `require("events")` is Node.js, `require("events/")` is the npm package.
const BUILTIN: [&str; 56] = [
    "assert", "assert/strict", "async_hooks", "buffer", "child_process", "cluster", "console", "constants", "crypto", "dgram",
    "diagnostics_channel", "dns", "dns/promises", "domain", "events", "fs", "fs/promises", "http", "http2", "https", "inspector",
    "inspector/promises", "module", "net", "os", "path", "path/posix", "path/win32", "perf_hooks", "process", "punycode",
    "querystring", "readline", "readline/promises", "repl", "stream", "stream/consumers", "stream/promises", "stream/web",
    "string_decoder", "sys", "timers", "timers/promises", "tls", "trace_events", "tty", "url", "util", "util/types", "v8", "vm",
    "wasi", "worker_threads", "zlib", "bun", "electron/main",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn found(file: &str, text: &str) -> Vec<String> {
        read(Path::new(file), text).unwrap().into_iter().map(|i| format!("{}:{}", i.package, i.line)).collect()
    }

    #[test]
    fn finds_every_kind_of_import() {
        let js = "import a from 'a'\nimport '@s/b/c.js'\nexport * from 'd/e'\nexport { x } from 'f'\nconst g = require('g'), h = await import('h')\nrequire.resolve('i')";
        assert_eq!(found("x.js", js), ["a:1", "@s/b:2", "d:3", "f:4", "g:5", "h:5", "i:6"]);
        assert_eq!(found("x.ts", "import type { A } from 'a'\nimport b = require('b')\nlet c: import('c').C"), ["a:1", "b:2", "c:3"]);
        assert_eq!(found("x.jsx", "const x = <p>don't import 'no'</p>\nimport y from 'y'"), ["y:2"]);
        assert_eq!(found("x.vue", "<template>\n<p/></template>\n<script setup lang=\"ts\">\nimport { a } from 'a'\n</script>"), ["a:4"]);
        assert_eq!(found("x.astro", "---\nimport a from 'a'\n---\n<p>it's</p><script>import 'b'</script>"), ["a:2", "b:4"]);
    }

    #[test]
    fn leaves_out_what_is_not_a_package() {
        for s in ["./a", "../a", "/a", "#a", "~/a", "@/a", "node:fs", "fs", "fs/promises", "https://a.b/c.js", "virtual:x", "raw!a"] {
            assert_eq!(package_of(s), None, "{s}");
        }
        assert_eq!((package_of("events/"), package_of("a?raw"), package_of("@s/a")), (Some("events"), Some("a"), Some("@s/a")));
        assert_eq!(found("x.js", "// require('a')\nconst s = \"import 'b'\"\ntry { require('c') } catch {}\ntry { d() } finally { require('e') }\nrequire.resolve('f', { paths: [g] })"), ["e:4"]);
    }

    #[test]
    fn deeply_nested_code_is_read() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("sum.js"), format!("import 'a'\nx = 1{}", "+1".repeat(100_000))).unwrap();
        std::fs::write(d.path().join("list.js"), format!("import 'b'\nx = {}{}", "[".repeat(20_000), "]".repeat(20_000))).unwrap();
        let found: Vec<_> = scan(d.path(), |_| false).into_iter().map(|s| s.imports.unwrap()[0].package.clone()).collect();
        assert_eq!(found, ["b", "a"]);
    }

    #[test]
    fn unreadable_files_are_reported() {
        assert!(read(Path::new("x.js"), "const = ;;; {{{").is_none());
    }
}
