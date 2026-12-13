use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::Risk;

const READ_ONLY: &[&str] = &[
    "test", "[", "true", "false", "pwd", "echo", "printf", "ls", "cat", "head", "tail", "wc",
    "grep", "rg", "sort", "uniq", "diff", "cmp", "file", "stat", "du", "which", "type", "env",
    "date", "basename", "dirname", "realpath", "tree", "find",
];

const WALK_LIMIT: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    Sep(Sep),
    Redir { out: bool, target: String },
    Dup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sep {
    And,
    Or,
    Seq,
    Pipe,
}

#[derive(Default)]
struct Simple {
    words: Vec<String>,
    outputs: Vec<String>,
    inputs: Vec<String>,
}

type Verdict = std::result::Result<Risk, String>;

pub fn classify(command: &str, workdir: &Path, extra_allow: &[String]) -> (Risk, String) {
    match analyze(command, workdir, extra_allow) {
        Ok((Risk::ReadOnly, _)) => (Risk::ReadOnly, "read-only commands".to_owned()),
        Ok((Risk::Reversible, _)) => (
            Risk::Reversible,
            "writes stay inside the workdir; the checkpoint after the call can undo them"
                .to_owned(),
        ),
        Ok((Risk::Irreversible, _)) => (Risk::Irreversible, "irreversible".to_owned()),
        Err(reason) => (Risk::Irreversible, reason),
    }
}

pub fn write_targets(command: &str, workdir: &Path, extra_allow: &[String]) -> Option<Vec<String>> {
    let (_, writes) = analyze(command, workdir, extra_allow).ok()?;
    let root = workdir.canonicalize().ok()?;
    writes?
        .iter()
        .map(|p| crate::root_relative(&root, p))
        .collect()
}

#[derive(Default)]
struct Writes(Option<BTreeSet<PathBuf>>);

impl Writes {
    fn add(&mut self, path: PathBuf) {
        if let Some(set) = &mut self.0 {
            set.insert(path);
        }
    }

    fn unknown(&mut self) {
        self.0 = None;
    }
}

fn analyze(
    command: &str,
    workdir: &Path,
    extra_allow: &[String],
) -> std::result::Result<(Risk, Option<BTreeSet<PathBuf>>), String> {
    let root = workdir
        .canonicalize()
        .map_err(|e| format!("workdir unavailable: {e}"))?;
    let toks = lex(command)?;
    let commands = split(toks)?;
    if commands.is_empty() {
        return Err("empty command".to_owned());
    }
    let ctx = Ctx::new(&root);
    let mut cwds: Vec<PathBuf> = vec![root.clone()];
    let mut risk = Risk::ReadOnly;
    let mut writes = Writes(Some(BTreeSet::new()));
    for cmd in commands {
        let r = simple(&ctx, &mut cwds, &cmd, extra_allow, &mut writes)?;
        risk = risk.max(r);
    }
    Ok((risk, writes.0))
}

fn lex(src: &str) -> std::result::Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut i = 0;
    let flush = |toks: &mut Vec<Tok>, word: &mut String, in_word: &mut bool| {
        if *in_word {
            toks.push(Tok::Word(std::mem::take(word)));
            *in_word = false;
        }
    };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            ' ' | '\t' => {
                flush(&mut toks, &mut word, &mut in_word);
                i += 1;
            }
            '\n' => {
                flush(&mut toks, &mut word, &mut in_word);
                toks.push(Tok::Sep(Sep::Seq));
                i += 1;
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\'' => {
                in_word = true;
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err("unterminated quote".to_owned()),
                        Some('\'') => break,
                        Some(&ch) => word.push(ch),
                    }
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                in_word = true;
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err("unterminated quote".to_owned()),
                        Some('"') => break,
                        Some('$') | Some('`') => {
                            return Err("expansion or substitution inside double quotes".to_owned());
                        }
                        Some('\\') => {
                            i += 1;
                            match chars.get(i) {
                                Some(&ch) if matches!(ch, '"' | '\\' | '$' | '`') => word.push(ch),
                                Some(&ch) => {
                                    word.push('\\');
                                    word.push(ch);
                                }
                                None => return Err("unterminated quote".to_owned()),
                            }
                        }
                        Some(&ch) => word.push(ch),
                    }
                    i += 1;
                }
                i += 1;
            }
            '\\' => {
                match next {
                    Some('\n') => {}
                    Some(ch) => {
                        word.push(ch);
                        in_word = true;
                    }
                    None => return Err("trailing backslash".to_owned()),
                }
                i += 2;
            }
            '$' => return Err("variable expansion or command substitution".to_owned()),
            '`' => return Err("command substitution".to_owned()),
            '(' | ')' => return Err("subshell or process substitution".to_owned()),
            '*' | '?' => return Err("unquoted glob".to_owned()),
            '[' => {
                let alone = !in_word && matches!(next, None | Some(' ' | '\t' | '\n'));
                if !alone {
                    return Err("unquoted glob".to_owned());
                }
                word.push(c);
                in_word = true;
                i += 1;
            }
            '{' | '}' => return Err("brace expansion or group".to_owned()),
            '~' => return Err("tilde expansion".to_owned()),
            ';' => {
                flush(&mut toks, &mut word, &mut in_word);
                toks.push(Tok::Sep(Sep::Seq));
                i += 1;
            }
            '&' => {
                flush(&mut toks, &mut word, &mut in_word);
                match next {
                    Some('&') => {
                        toks.push(Tok::Sep(Sep::And));
                        i += 2;
                    }
                    Some('>') => {
                        i += 2;
                        if chars.get(i) == Some(&'>') {
                            i += 1;
                        }
                        let (target, ni) = redirect_target(&chars, i)?;
                        toks.push(Tok::Redir { out: true, target });
                        i = ni;
                    }
                    _ => return Err("background job".to_owned()),
                }
            }
            '|' => {
                flush(&mut toks, &mut word, &mut in_word);
                match next {
                    Some('|') => {
                        toks.push(Tok::Sep(Sep::Or));
                        i += 2;
                    }
                    Some('&') => {
                        toks.push(Tok::Sep(Sep::Pipe));
                        i += 2;
                    }
                    _ => {
                        toks.push(Tok::Sep(Sep::Pipe));
                        i += 1;
                    }
                }
            }
            '<' => {
                if in_word && word.chars().all(|ch| ch.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                flush(&mut toks, &mut word, &mut in_word);
                if matches!(next, Some('<' | '(' | '>' | '&')) {
                    return Err("heredoc, process substitution or fd redirection".to_owned());
                }
                let (target, ni) = redirect_target(&chars, i + 1)?;
                toks.push(Tok::Redir { out: false, target });
                i = ni;
            }
            '>' => {
                if in_word && word.chars().all(|ch| ch.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                flush(&mut toks, &mut word, &mut in_word);
                i += 1;
                match chars.get(i) {
                    Some('(') => return Err("process substitution".to_owned()),
                    Some('&') => {
                        i += 1;
                        let start = i;
                        while i < chars.len() && chars[i].is_ascii_digit() {
                            i += 1;
                        }
                        if i == start
                            || matches!(chars.get(i), Some(ch) if !matches!(ch, ' ' | '\t' | '\n' | ';' | '&' | '|'))
                        {
                            return Err("unsupported fd redirection".to_owned());
                        }
                        toks.push(Tok::Dup);
                        continue;
                    }
                    Some('>') | Some('|') => i += 1,
                    _ => {}
                }
                let (target, ni) = redirect_target(&chars, i)?;
                toks.push(Tok::Redir { out: true, target });
                i = ni;
            }
            _ => {
                word.push(c);
                in_word = true;
                i += 1;
            }
        }
    }
    flush(&mut toks, &mut word, &mut in_word);
    Ok(toks)
}

fn redirect_target(chars: &[char], mut i: usize) -> std::result::Result<(String, usize), String> {
    while matches!(chars.get(i), Some(' ' | '\t')) {
        i += 1;
    }
    let rest: String = chars[i.min(chars.len())..].iter().collect();
    let toks = lex_one_word(&rest)?;
    match toks {
        Some((w, used)) => Ok((w, i + used)),
        None => Err("redirection without a target".to_owned()),
    }
}

fn lex_one_word(rest: &str) -> std::result::Result<Option<(String, usize)>, String> {
    let chars: Vec<char> = rest.chars().collect();
    let mut end = 0;
    let mut in_single = false;
    let mut in_double = false;
    while end < chars.len() {
        let c = chars[end];
        if in_single {
            in_single = c != '\'';
        } else if in_double {
            if c == '\\' {
                end += 1;
            } else {
                in_double = c != '"';
            }
        } else {
            match c {
                '\'' => in_single = true,
                '"' => in_double = true,
                '\\' => end += 1,
                ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' => break,
                _ => {}
            }
        }
        end += 1;
    }
    let end = end.min(chars.len());
    let piece: String = chars[..end].iter().collect();
    match lex(&piece)?.as_slice() {
        [] => Ok(None),
        [Tok::Word(w)] => Ok(Some((w.clone(), end))),
        _ => Err("unsupported redirection target".to_owned()),
    }
}

fn split(toks: Vec<Tok>) -> std::result::Result<Vec<Simple>, String> {
    let mut out = Vec::new();
    let mut cur = Simple::default();
    let mut has_any = false;
    for t in toks {
        match t {
            Tok::Word(w) => {
                cur.words.push(w);
                has_any = true;
            }
            Tok::Redir { out: true, target } => {
                cur.outputs.push(target);
                has_any = true;
            }
            Tok::Redir { out: false, target } => {
                cur.inputs.push(target);
                has_any = true;
            }
            Tok::Dup => has_any = true,
            Tok::Sep(sep) => {
                if has_any {
                    out.push(std::mem::take(&mut cur));
                    has_any = false;
                } else if sep != Sep::Seq {
                    return Err("empty command in a list".to_owned());
                }
            }
        }
    }
    if has_any {
        out.push(cur);
    }
    for c in &out {
        if c.words.is_empty() {
            return Err("redirection without a command".to_owned());
        }
    }
    Ok(out)
}

struct Ctx<'a> {
    root: &'a Path,
    global: Gitignore,
}

impl<'a> Ctx<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            global: Gitignore::global().0,
        }
    }

    fn resolve(&self, cwd: &Path, arg: &str) -> std::result::Result<PathBuf, String> {
        let joined = if Path::new(arg).is_absolute() {
            PathBuf::from(arg)
        } else {
            cwd.join(arg)
        };
        let mut out = PathBuf::new();
        for comp in joined.components() {
            match comp {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
        if !out.starts_with(self.root) {
            return Err(format!("path outside the workdir: {arg}"));
        }
        Ok(out)
    }

    fn check_inside(&self, path: &Path, arg: &str) -> std::result::Result<(), String> {
        let Ok(rel) = path.strip_prefix(self.root) else {
            return Err(format!("path outside the workdir: {arg}"));
        };
        let mut cur = self.root.to_path_buf();
        for comp in rel.components() {
            let name = comp.as_os_str();
            if name.eq_ignore_ascii_case(".git") {
                return Err(format!("path touches .git: {arg}"));
            }
            if cur != self.root && cur.join(".git").symlink_metadata().is_ok() {
                return Err(format!("path inside a nested repository: {arg}"));
            }
            cur.push(name);
            if let Ok(meta) = cur.symlink_metadata()
                && meta.file_type().is_symlink()
            {
                return Err(format!("path goes through a symlink: {arg}"));
            }
        }
        Ok(())
    }

    fn ignored(&self, path: &Path) -> bool {
        let is_dir = path.is_dir();
        let Ok(rel) = path.strip_prefix(self.root) else {
            return true;
        };
        if rel.as_os_str().is_empty()
            || self
                .global
                .matched_path_or_any_parents(rel, is_dir)
                .is_ignore()
        {
            return true;
        }
        let mut dir = self.root.to_path_buf();
        let mut comps: Vec<_> = rel.components().collect();
        comps.pop();
        let mut dirs = vec![dir.clone()];
        for c in comps {
            dir.push(c.as_os_str());
            dirs.push(dir.clone());
        }
        for d in dirs {
            let mut b = GitignoreBuilder::new(&d);
            let mut any = false;
            for f in [d.join(".gitignore"), d.join(".git/info/exclude")] {
                if f.is_file() {
                    any = true;
                    if b.add(&f).is_some() {
                        return true;
                    }
                }
            }
            if !any {
                continue;
            }
            let (Ok(gi), Ok(local)) = (b.build(), path.strip_prefix(&d)) else {
                return true;
            };
            if local.as_os_str().is_empty()
                || gi.matched_path_or_any_parents(local, is_dir).is_ignore()
            {
                return true;
            }
        }
        false
    }

    fn check_write(
        &self,
        cwds: &[PathBuf],
        arg: &str,
    ) -> std::result::Result<Vec<PathBuf>, String> {
        let mut out = Vec::new();
        for cwd in cwds {
            let p = self.resolve(cwd, arg)?;
            if p == self.root {
                return Err(format!("path is the workdir itself: {arg}"));
            }
            self.check_inside(&p, arg)?;
            if p.file_name().is_some_and(|n| n == ".gitignore") {
                return Err(format!(
                    "writing .gitignore changes what checkpoints keep: {arg}"
                ));
            }
            if self.ignored(&p) {
                return Err(format!(
                    "path is gitignored, checkpoints cannot restore it: {arg}"
                ));
            }
            out.push(p);
        }
        Ok(out)
    }

    fn check_read(&self, cwds: &[PathBuf], arg: &str) -> std::result::Result<(), String> {
        if arg == "/dev/null" || arg == "-" {
            return Ok(());
        }
        for cwd in cwds {
            let p = self.resolve(cwd, arg)?;
            self.check_inside(&p, arg)?;
        }
        Ok(())
    }

    fn check_reads(
        &self,
        cwds: &[PathBuf],
        prog: &str,
        args: &[String],
        inputs: &[String],
    ) -> std::result::Result<(), String> {
        for input in inputs {
            self.check_read(cwds, input)?;
        }
        if matches!(prog, "echo" | "printf") {
            return Ok(());
        }
        let mut opts_done = false;
        for a in args {
            if opts_done || !a.starts_with('-') {
                self.check_read(cwds, a)?;
            } else if a == "--" {
                opts_done = true;
            } else if let Some((_, value)) = a.split_once('=') {
                self.check_read(cwds, value)?;
            } else if !a.starts_with("--") && a.contains('/') {
                return Err(format!("path outside the workdir: {a}"));
            }
        }
        Ok(())
    }

    fn check_tree(&self, dir: &Path, arg: &str) -> std::result::Result<(), String> {
        let mut stack = vec![dir.to_path_buf()];
        let mut seen = 0usize;
        while let Some(d) = stack.pop() {
            let Ok(meta) = d.symlink_metadata() else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let entries = std::fs::read_dir(&d).map_err(|e| format!("cannot read {arg}: {e}"))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("cannot read {arg}: {e}"))?;
                seen += 1;
                if seen > WALK_LIMIT {
                    return Err(format!("directory too large to verify: {arg}"));
                }
                let p = entry.path();
                if entry.file_name().eq_ignore_ascii_case(".git") {
                    return Err(format!("directory contains a repository: {arg}"));
                }
                let ft = entry
                    .file_type()
                    .map_err(|e| format!("cannot read {arg}: {e}"))?;
                if ft.is_symlink() {
                    return Err(format!("directory contains a symlink: {arg}"));
                }
                if self.ignored(&p) {
                    return Err(format!("directory contains gitignored files: {arg}"));
                }
                if ft.is_dir() {
                    stack.push(p);
                }
            }
        }
        Ok(())
    }
}

fn options_ok(
    args: &[String],
    short: &str,
    long: &[&str],
) -> std::result::Result<Vec<String>, String> {
    let mut paths = Vec::new();
    let mut opts_done = false;
    for a in args {
        if opts_done || !a.starts_with('-') || a == "-" {
            paths.push(a.clone());
        } else if a == "--" {
            opts_done = true;
        } else if a.starts_with("--") {
            if !long.contains(&a.as_str()) {
                return Err(format!("option not allowed: {a}"));
            }
        } else if !a[1..].chars().all(|c| short.contains(c)) {
            return Err(format!("option not allowed: {a}"));
        }
    }
    Ok(paths)
}

fn prefix_allowed(words: &[String], extra_allow: &[String]) -> bool {
    extra_allow.iter().any(|p| {
        let parts: Vec<&str> = p.split_whitespace().collect();
        !parts.is_empty()
            && words.len() >= parts.len()
            && words.iter().zip(&parts).all(|(w, p)| w == p)
    })
}

fn read_only_args(prog: &str, args: &[String]) -> std::result::Result<(), String> {
    let has = |pred: &dyn Fn(&str) -> bool| args.iter().any(|a| pred(a));
    let bad = match prog {
        "env" => !args.is_empty(),
        "find" => has(&|a| {
            matches!(
                a,
                "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete" | "-fls"
            ) || a.starts_with("-fprint")
        }),
        "sort" => has(&|a| {
            a.starts_with("--o")
                || a.starts_with("--compress")
                || (a.starts_with('-') && !a.starts_with("--") && a.contains('o'))
        }),
        "uniq" => args.iter().filter(|a| !a.starts_with('-')).count() > 1,
        "tree" => has(&|a| a.starts_with("-o") || a.starts_with("-R") || a.starts_with("--output")),
        "date" => has(&|a| a.starts_with("-s") || a.starts_with("--set")),
        "file" => has(&|a| a == "-C" || a.starts_with("--compile")),
        "rg" => has(&|a| a.starts_with("--pre")),
        _ => false,
    };
    if bad {
        return Err(format!(
            "{prog} with these arguments can write or run programs"
        ));
    }
    Ok(())
}

fn simple(
    ctx: &Ctx<'_>,
    cwds: &mut Vec<PathBuf>,
    cmd: &Simple,
    extra_allow: &[String],
    writes: &mut Writes,
) -> Verdict {
    let prog = cmd.words[0].as_str();
    let args = &cmd.words[1..];
    if prog.contains('=') {
        return Err("variable assignment".to_owned());
    }
    let mut risk = Risk::ReadOnly;
    for target in &cmd.outputs {
        if target == "/dev/null" {
            continue;
        }
        for p in ctx.check_write(cwds, target)? {
            writes.add(p);
        }
        risk = Risk::Reversible;
    }
    if matches!(prog, "eval" | "exec" | "source" | "." | "sudo" | "su") {
        return Err(format!("not allowed: {prog}"));
    }
    if prefix_allowed(&cmd.words, extra_allow) {
        ctx.check_reads(cwds, prog, args, &cmd.inputs)?;
        writes.unknown();
        return Ok(Risk::Reversible);
    }
    if prog.contains('/') {
        return Err(format!("program given by path: {prog}"));
    }
    if prog == "cd" {
        let [dir] = args else {
            return Err("cd needs exactly one directory".to_owned());
        };
        ctx.check_reads(cwds, prog, &[], &cmd.inputs)?;
        let mut next: BTreeSet<PathBuf> = cwds.iter().cloned().collect();
        for cwd in cwds.iter() {
            let p = ctx.resolve(cwd, dir)?;
            ctx.check_inside(&p, dir)?;
            next.insert(p);
        }
        *cwds = next.into_iter().collect();
        return Ok(risk);
    }
    if READ_ONLY.contains(&prog) {
        read_only_args(prog, args)?;
        ctx.check_reads(cwds, prog, args, &cmd.inputs)?;
        return Ok(risk);
    }
    let paths = match prog {
        "mkdir" => options_ok(args, "pv", &["--parents", "--verbose"])?,
        "touch" => options_ok(args, "c", &["--no-create"])?,
        "cp" => options_ok(args, "fnpv", &["--force", "--no-clobber", "--verbose"])?,
        "mv" => options_ok(args, "fnv", &["--force", "--no-clobber", "--verbose"])?,
        "rm" => options_ok(
            args,
            "frRvd",
            &["--force", "--recursive", "--verbose", "--dir"],
        )?,
        _ => return Err(format!("not in the reversible list: {prog}")),
    };
    if paths.is_empty() {
        return Err(format!("{prog} without paths"));
    }
    ctx.check_reads(cwds, prog, args, &cmd.inputs)?;
    let recursive = prog == "rm"
        && args.iter().take_while(|a| *a != "--").any(|a| {
            a == "--recursive"
                || (a.starts_with('-')
                    && !a.starts_with("--")
                    && (a.contains('r') || a.contains('R')))
        });
    let copies = matches!(prog, "cp" | "mv");
    for (i, arg) in paths.iter().enumerate() {
        let source = i + 1 < paths.len();
        for p in ctx.check_write(cwds, arg)? {
            if prog == "mv" && source && p.is_dir() {
                return Err(format!("moving a directory: {arg}"));
            }
            if recursive {
                ctx.check_tree(&p, arg)?;
            }
            let dest_dir = copies && !source && p.is_dir();
            if !(prog == "cp" && source) && !dest_dir {
                writes.add(p);
            }
        }
    }
    if matches!(prog, "cp" | "mv")
        && let Some(dest) = paths.last()
    {
        for cwd in cwds.iter() {
            let d = ctx.resolve(cwd, dest)?;
            if d.is_dir() {
                for src in &paths[..paths.len() - 1] {
                    let name = Path::new(src)
                        .file_name()
                        .ok_or_else(|| format!("source without a file name: {src}"))?;
                    let joined = d.join(name);
                    let shown = joined.to_string_lossy().into_owned();
                    for p in ctx.check_write(std::slice::from_ref(cwd), &shown)? {
                        writes.add(p);
                    }
                }
            }
        }
    }
    Ok(Risk::Reversible)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::write(d.path().join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::write(d.path().join("a.txt"), "a").unwrap();
        d
    }

    fn risk(d: &tempfile::TempDir, cmd: &str) -> Risk {
        classify(cmd, d.path(), &[]).0
    }

    #[test]
    fn table() {
        let d = tmp();
        let cases: &[(&str, Risk)] = &[
            ("ls -la", Risk::ReadOnly),
            ("cat a.txt | grep a | wc -l", Risk::ReadOnly),
            ("git status", Risk::Irreversible),
            ("git log --oneline -5", Risk::Irreversible),
            ("cat /etc/passwd", Risk::Irreversible),
            ("cat ../x", Risk::Irreversible),
            ("cd sub && cat ../../x", Risk::Irreversible),
            ("grep -r key ~/.ssh", Risk::Irreversible),
            ("head /home/u/.ssh/id_rsa", Risk::Irreversible),
            ("grep --file=/etc/passwd x", Risk::Irreversible),
            ("grep -f/etc/passwd x", Risk::Irreversible),
            ("wc -l < /etc/passwd", Risk::Irreversible),
            ("cat < a.txt", Risk::ReadOnly),
            ("cat sub/../a.txt -- -", Risk::ReadOnly),
            ("echo /etc/passwd", Risk::ReadOnly),
            ("printf '%s' ../x", Risk::ReadOnly),
            ("[ -f a.txt ] && echo yes", Risk::ReadOnly),
            ("find . -name '*.rs'", Risk::ReadOnly),
            ("cd sub && ls", Risk::ReadOnly),
            ("grep -r foo . 2>/dev/null", Risk::ReadOnly),
            ("ls >/dev/null 2>&1", Risk::ReadOnly),
            ("echo '$HOME *' ", Risk::ReadOnly),
            ("echo x > out.txt", Risk::Reversible),
            ("echo x>out.txt; ls 2>/dev/null", Risk::Reversible),
            ("mv sub sub2", Risk::Irreversible),
            ("echo x >> sub/out.txt", Risk::Reversible),
            ("cd sub && echo x > out.txt", Risk::Reversible),
            ("mkdir -p sub/new && touch sub/new/f", Risk::Reversible),
            ("cp a.txt b.txt && mv b.txt sub", Risk::Reversible),
            ("rm -f a.txt", Risk::Reversible),
            ("rm -rf sub", Risk::Reversible),
            ("echo x > /tmp/x", Risk::Irreversible),
            ("echo x > ../x", Risk::Irreversible),
            ("cd sub && echo x > ../../x", Risk::Irreversible),
            ("cd .. && ls", Risk::Irreversible),
            ("rm -rf .", Risk::Irreversible),
            ("rm -r sub/..", Risk::Irreversible),
            ("echo $(id)", Risk::Irreversible),
            ("echo `id`", Risk::Irreversible),
            ("echo $HOME", Risk::Irreversible),
            ("echo \"$HOME\"", Risk::Irreversible),
            ("ls *.rs", Risk::Irreversible),
            ("ls ~", Risk::Irreversible),
            ("sudo ls", Risk::Irreversible),
            ("curl x", Risk::Irreversible),
            ("git push", Risk::Irreversible),
            ("git -c x=y status", Risk::Irreversible),
            ("git branch -D main", Risk::Irreversible),
            ("git diff --output=x", Risk::Irreversible),
            ("find . -delete", Risk::Irreversible),
            ("find . -exec rm {} ;", Risk::Irreversible),
            ("sort -o x a.txt", Risk::Irreversible),
            ("sleep 1 &", Risk::Irreversible),
            ("(ls)", Risk::Irreversible),
            ("cat <<EOF", Risk::Irreversible),
            ("diff <(ls) a.txt", Risk::Irreversible),
            ("eval ls", Risk::Irreversible),
            (". ./x", Risk::Irreversible),
            ("FOO=1 ls", Risk::Irreversible),
            ("env FOO=1 ls", Risk::Irreversible),
            ("/bin/ls", Risk::Irreversible),
            ("ln -s a.txt b", Risk::Irreversible),
            ("cp -r sub other", Risk::Irreversible),
            ("echo x > a{1,2}", Risk::Irreversible),
            ("", Risk::Irreversible),
        ];
        for (cmd, want) in cases {
            assert_eq!(
                risk(&d, cmd),
                *want,
                "{cmd}: {:?}",
                classify(cmd, d.path(), &[])
            );
        }
    }

    #[test]
    fn gitignored_and_git_targets_rejected() {
        let d = tmp();
        std::fs::create_dir(d.path().join("target")).unwrap();
        for cmd in [
            "echo x > .git/config",
            "echo x > sub/../.git/HEAD",
            "echo x > build.log",
            "echo x > target/out",
            "touch target/a",
            "rm -rf sub/.git",
            "echo '*' > .gitignore",
        ] {
            let (r, reason) = classify(cmd, d.path(), &[]);
            assert_eq!(r, Risk::Irreversible, "{cmd}");
            assert!(!reason.is_empty());
        }
    }

    #[test]
    fn recursive_rm_rejects_ignored_contents() {
        let d = tmp();
        std::fs::write(d.path().join("sub/x.log"), "").unwrap();
        assert_eq!(risk(&d, "rm -r sub"), Risk::Irreversible);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_on_path_rejected() {
        let d = tmp();
        std::os::unix::fs::symlink("/tmp", d.path().join("link")).unwrap();
        assert_eq!(risk(&d, "echo x > link/f"), Risk::Irreversible);
        assert_eq!(risk(&d, "rm link"), Risk::Irreversible);
    }

    fn writes(d: &tempfile::TempDir, cmd: &str) -> Option<Vec<String>> {
        write_targets(cmd, d.path(), &[])
    }

    #[test]
    fn write_targets_list_every_written_path() {
        let d = tmp();
        let s = |v: &[&str]| Some(v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>());
        assert_eq!(writes(&d, "cat a.txt | wc -l"), s(&[]));
        assert_eq!(
            writes(&d, "echo hi > sub/x.txt 2>/dev/null"),
            s(&["sub/x.txt"])
        );
        assert_eq!(
            writes(&d, "mkdir -p sub/new && touch sub/new/f"),
            s(&["sub/new", "sub/new/f"])
        );
        assert_eq!(writes(&d, "cp a.txt b.txt"), s(&["b.txt"]));
        assert_eq!(writes(&d, "cp a.txt sub"), s(&["sub/a.txt"]));
        assert_eq!(writes(&d, "mv a.txt sub"), s(&["a.txt", "sub/a.txt"]));
        assert_eq!(writes(&d, "cd sub && rm -f old"), s(&["old", "sub/old"]));
        assert_eq!(writes(&d, "git status"), None);
        assert_eq!(writes(&d, "echo x > ../out"), None);
        assert_eq!(
            write_targets("cargo fmt", d.path(), &["cargo fmt".to_owned()]),
            None
        );
    }

    #[test]
    fn extra_allow_matches_token_prefix() {
        let d = tmp();
        let allow = vec!["cargo test".to_owned()];
        assert_eq!(
            classify("cargo test -p x", d.path(), &allow).0,
            Risk::Reversible
        );
        assert_eq!(
            classify("cargo testx", d.path(), &allow).0,
            Risk::Irreversible
        );
        assert_eq!(
            classify("cargo build", d.path(), &allow).0,
            Risk::Irreversible
        );
        assert_eq!(
            classify("cargo test > /tmp/x", d.path(), &allow).0,
            Risk::Irreversible
        );
    }

    #[test]
    fn reason_names_program() {
        let d = tmp();
        let (r, reason) = classify("curl x", d.path(), &[]);
        assert_eq!(r, Risk::Irreversible);
        assert_eq!(reason, "not in the reversible list: curl");
        let (_, reason) = classify("git status", d.path(), &[]);
        assert_eq!(reason, "not in the reversible list: git");
        let (_, reason) = classify("cat /etc/passwd", d.path(), &[]);
        assert_eq!(reason, "path outside the workdir: /etc/passwd");
        let allow = vec!["cargo test".to_owned()];
        let (r, reason) = classify("cargo test --manifest-path /x/Cargo.toml", d.path(), &allow);
        assert_eq!(r, Risk::Irreversible);
        assert_eq!(reason, "path outside the workdir: /x/Cargo.toml");
    }
}
