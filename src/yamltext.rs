//! Format-preserving, line-based editing of compose files.
//!
//! Parsing a YAML file into a value tree and dumping it again **destroys** anchors (`&x`),
//! aliases (`*x`), merge keys (`<<`), comments, quoting and layout - a compose file that uses
//! `x-logging: &logging` / `logging: *logging` would be silently rewritten with every alias
//! expanded. DDF therefore never re-serialises a file it edits. All mutations here work on the
//! original *text*: a service is located by indentation, its lines are replaced / copied /
//! removed, and everything else - including anchors, comments, blank lines, CRLF line endings
//! and a UTF-8 BOM - is left byte-for-byte untouched. Callers re-parse the result with the real
//! YAML parser and refuse to write it if it is invalid.

use crate::error::{DdfError, Result};

/// A compose file as lines plus the details needed to write it back unchanged.
#[derive(Debug, Clone)]
pub struct Doc {
    lines: Vec<String>,
    eol: &'static str,
    final_newline: bool,
    bom: bool,
}

/// A mapping key found on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// Unquoted key text.
    pub name: String,
    /// Byte offset of the key token start (after indentation).
    pub start: usize,
    /// Byte offset just past the key token (including closing quote).
    pub end: usize,
    /// Byte offset of the `:`.
    pub colon: usize,
    /// Quote character used, if any.
    pub quote: Option<char>,
}

#[derive(Debug, Clone)]
struct Section {
    key_line: usize,
    start: usize,
    end: usize,
    child_indent: usize,
    inline: Option<String>,
}

#[derive(Debug, Clone)]
struct Block {
    name: String,
    /// First line of leading comments (== `start` when none).
    lead: usize,
    start: usize,
    end: usize,
}

/// Number of leading spaces.
pub fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

fn is_blank(l: &str) -> bool {
    l.trim().is_empty()
}

fn is_comment(l: &str) -> bool {
    l.trim_start().starts_with('#')
}

fn skippable(l: &str) -> bool {
    is_blank(l) || is_comment(l)
}

/// Find the mapping key on `line` (`  name: value`, `  "name": value`).
pub fn parse_key(line: &str) -> Option<Key> {
    let start = indent(line);
    let t = &line[start..];
    let first = t.chars().next()?;
    if first == '"' || first == '\'' {
        let b = t.as_bytes();
        let mut i = 1;
        while i < b.len() {
            if first == '"' && b[i] == b'\\' {
                i += 2;
                continue;
            }
            if b[i] == first as u8 {
                if first == '\'' && b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                break;
            }
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        let end = start + i + 1;
        let rest = &line[end..];
        let after = rest.trim_start_matches(' ');
        if !after.starts_with(':') {
            return None;
        }
        let colon = end + (rest.len() - after.len());
        let next = line[colon + 1..].chars().next();
        if next.is_some_and(|c| !c.is_whitespace()) {
            return None;
        }
        return Some(Key { name: t[1..i].to_string(), start, end, colon, quote: Some(first) });
    }
    if "-?[]{}#&*!|>%@`,".contains(first) {
        return None;
    }
    let mut prev = ' ';
    for (i, c) in t.char_indices() {
        if c == '#' && prev.is_whitespace() {
            return None;
        }
        if c == ':' {
            let next = t[i + 1..].chars().next();
            if next.is_none() || next.is_some_and(char::is_whitespace) {
                let name = t[..i].trim_end().to_string();
                if name.is_empty() {
                    return None;
                }
                return Some(Key { name, start, end: start + i, colon: start + i, quote: None });
            }
        }
        prev = c;
    }
    None
}

/// The text after the colon with any trailing ` # comment` removed.
fn value_of(line: &str, key: &Key) -> String {
    let rest = &line[key.colon + 1..];
    let mut prev = ' ';
    let mut quote: Option<char> = None;
    for (i, c) in rest.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if (c == '"' || c == '\'') && prev.is_whitespace() {
                    quote = Some(c);
                } else if c == '#' && prev.is_whitespace() {
                    return rest[..i].trim().to_string();
                }
            }
        }
        prev = c;
    }
    rest.trim().to_string()
}

/// Quote a scalar only when plain style would be wrong.
pub fn scalar(s: &str) -> String {
    let needs = s.is_empty()
        || s.starts_with(|c: char| c.is_whitespace() || "-?:,[]{}#&*!|>'\"%@`".contains(c))
            && !(s.starts_with('-') && s.len() > 1 && !s[1..].starts_with(' '))
        || s.ends_with(char::is_whitespace)
        || s.contains(" #")
        || s.contains(": ")
        || s.ends_with(':');
    if needs {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        s.to_string()
    }
}

impl Doc {
    /// Split text into lines, remembering the line ending style.
    pub fn parse(text: &str) -> Self {
        let bom = text.starts_with('\u{feff}');
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let norm = text.replace("\r\n", "\n");
        let final_newline = norm.ends_with('\n');
        let mut lines: Vec<String> = norm.split('\n').map(str::to_string).collect();
        if final_newline {
            lines.pop();
        }
        Self { lines, eol, final_newline, bom }
    }

    /// Reassemble the text exactly as it will be written.
    pub fn text(&self) -> String {
        let mut s = String::new();
        if self.bom {
            s.push('\u{feff}');
        }
        s.push_str(&self.lines.join(self.eol));
        if self.final_newline && !self.lines.is_empty() {
            s.push_str(self.eol);
        }
        s
    }

    fn insert_lines(&mut self, at: usize, new: Vec<String>) {
        for (k, l) in new.into_iter().enumerate() {
            self.lines.insert(at + k, l);
        }
    }

    fn section(&self, key: &str) -> Option<Section> {
        let key_line = self
            .lines
            .iter()
            .position(|l| indent(l) == 0 && !skippable(l) && parse_key(l).is_some_and(|k| k.name == key))?;
        let k = parse_key(&self.lines[key_line])?;
        let inline = value_of(&self.lines[key_line], &k);
        let start = key_line + 1;
        let mut end = self.lines.len();
        for (j, l) in self.lines.iter().enumerate().skip(start) {
            if !skippable(l) && indent(l) == 0 {
                end = j;
                break;
            }
        }
        let child_indent = self.lines[start..end].iter().find(|l| !skippable(l)).map_or(0, |l| indent(l));
        while end > start
            && (is_blank(&self.lines[end - 1])
                || (is_comment(&self.lines[end - 1]) && indent(&self.lines[end - 1]) < child_indent.max(1)))
        {
            end -= 1;
        }
        Some(Section { key_line, start, end, child_indent, inline: (!inline.is_empty()).then_some(inline) })
    }

    fn blocks(&self, sec: &Section) -> Vec<Block> {
        let mut starts: Vec<(usize, String)> = Vec::new();
        if sec.inline.is_none() && sec.child_indent > 0 {
            for j in sec.start..sec.end {
                let l = &self.lines[j];
                if skippable(l) || indent(l) != sec.child_indent {
                    continue;
                }
                if let Some(k) = parse_key(l) {
                    if k.name != "<<" {
                        starts.push((j, k.name));
                    }
                }
            }
        }
        let mut out = Vec::new();
        for (i, (s, name)) in starts.iter().enumerate() {
            let raw_end = starts.get(i + 1).map_or(sec.end, |n| n.0);
            let mut end = raw_end;
            while end > s + 1
                && (is_blank(&self.lines[end - 1])
                    || (is_comment(&self.lines[end - 1]) && indent(&self.lines[end - 1]) <= sec.child_indent))
            {
                end -= 1;
            }
            let floor = if i == 0 { sec.start } else { out.last().map_or(sec.start, |b: &Block| b.end) };
            let mut lead = *s;
            while lead > floor
                && is_comment(&self.lines[lead - 1])
                && indent(&self.lines[lead - 1]) <= sec.child_indent
            {
                lead -= 1;
            }
            out.push(Block { name: name.clone(), lead, start: *s, end });
        }
        out
    }

    fn locate(&self, name: &str) -> Result<(Section, Block)> {
        let sec =
            self.section("services").ok_or_else(|| DdfError::not_found("No 'services' section found."))?;
        if sec.inline.is_some() {
            return Err(DdfError::invalid(
                "'services' is written in flow style ({...}); DDF cannot edit it safely. Edit the file by hand.",
            ));
        }
        let block = self
            .blocks(&sec)
            .into_iter()
            .find(|b| b.name == name)
            .ok_or_else(|| DdfError::not_found(format!("Service '{name}' not found.")))?;
        Ok((sec, block))
    }

    /// Names of services written in block style, in file order.
    pub fn service_names(&self) -> Vec<String> {
        self.section("services")
            .map(|s| self.blocks(&s))
            .unwrap_or_default()
            .into_iter()
            .map(|b| b.name)
            .collect()
    }

    /// Everything except the `services:` section (key line included), for integrity checks.
    pub fn outside_services(&self) -> String {
        let Some(sec) = self.section("services") else { return self.text().trim_end().to_string() };
        let mut v: Vec<&str> = self.lines[..sec.key_line].iter().map(String::as_str).collect();
        v.extend(self.lines[sec.end..].iter().map(String::as_str));
        let mut t = v.join("\n");
        while t.ends_with('\n') || t.ends_with(' ') {
            t.pop();
        }
        t
    }

    /// Raw (undedented) text of every block-style service, in file order.
    pub fn raw_blocks(&self) -> Vec<(String, String)> {
        let Some(sec) = self.section("services") else { return Vec::new() };
        self.blocks(&sec).into_iter().map(|b| (b.name, self.lines[b.start..b.end].join("\n"))).collect()
    }

    /// Raw text of a service (its key line and body), dedented so the key is at column 0.
    pub fn block_text(&self, name: &str) -> Option<String> {
        let (_, b) = self.locate(name).ok()?;
        let base = indent(&self.lines[b.start]);
        let body: Vec<String> = self.lines[b.start..b.end].iter().map(|l| dedent(l, base)).collect();
        Some(body.join("\n"))
    }

    /// Indentation step used inside services (default 2).
    fn step(&self, sec: &Section, block: Option<&Block>) -> usize {
        let search: Vec<&Block> = block.into_iter().collect();
        let _ = search;
        if let Some(b) = block {
            if let Some(l) = self.lines[b.start + 1..b.end].iter().find(|l| !skippable(l)) {
                let d = indent(l);
                if d > sec.child_indent {
                    return d - sec.child_indent;
                }
            }
        }
        2
    }

    // ----------------------------------------------------------- mutations

    /// Replace a service with user-edited text (key line optional).
    pub fn replace_block(&mut self, name: &str, new_text: &str) -> Result<()> {
        let (sec, b) = self.locate(name)?;
        let step = self.step(&sec, Some(&b));
        let new_lines = normalize_block(name, new_text, sec.child_indent, step)?;
        self.lines.splice(b.start..b.end, new_lines);
        Ok(())
    }

    /// Append a new service at the end of `services:` (creating the section if needed).
    pub fn add_block(&mut self, name: &str, body: Option<&str>) -> Result<()> {
        if let Some(sec) = self.section("services") {
            if sec.inline.as_deref() == Some("{}") {
                let k = parse_key(&self.lines[sec.key_line]).expect("key was just found");
                self.lines[sec.key_line].truncate(k.colon + 1);
            } else if sec.inline.is_some() {
                return Err(DdfError::invalid(
                    "'services' is written in flow style ({...}); DDF cannot edit it safely.",
                ));
            }
            let sec = self.section("services").expect("section exists");
            let indent_n = if sec.child_indent == 0 { 2 } else { sec.child_indent };
            let step = self.step(&sec, self.blocks(&sec).first());
            let lines = normalize_block(name, body.unwrap_or(""), indent_n, step)?;
            let at = self.blocks(&sec).last().map_or(sec.end, |b| b.end);
            self.lines.splice(at..at, lines);
        } else {
            let mut lines = vec!["services:".to_string()];
            lines.extend(normalize_block(name, body.unwrap_or(""), 2, 2)?);
            if self.lines.last().is_some_and(|l| !is_blank(l)) {
                self.lines.push(String::new());
            }
            self.lines.extend(lines);
            self.final_newline = true;
        }
        Ok(())
    }

    /// Delete a service (and the comment lines directly above it).
    pub fn remove_block(&mut self, name: &str) -> Result<()> {
        let (sec, b) = self.locate(name)?;
        let mut from = b.lead;
        let mut to = b.end;
        // drop one of two adjacent blank lines left behind
        if from > sec.start
            && to < self.lines.len()
            && is_blank(&self.lines[from - 1])
            && is_blank(&self.lines[to])
        {
            to += 1;
        } else if from == sec.start {
            let mut k = to;
            while k < self.lines.len() && is_blank(&self.lines[k]) {
                k += 1;
            }
            if k < self.lines.len() && indent(&self.lines[k]) > 0 {
                to = k;
            }
        }
        let only = self.blocks(&sec).len() == 1;
        self.lines.drain(from..to);
        if only {
            from = sec.key_line;
            let k = parse_key(&self.lines[from]).expect("key");
            self.lines[from].truncate(k.colon + 1);
            self.lines[from].push_str(" {}");
        }
        Ok(())
    }

    /// Copy a service as `new` directly after `source` (its anchor, if any, is not copied).
    pub fn duplicate_block(&mut self, source: &str, new: &str) -> Result<()> {
        let (_, b) = self.locate(source)?;
        let mut copy: Vec<String> = self.lines[b.start..b.end].to_vec();
        let k = parse_key(&copy[0]).expect("block starts with a key");
        let rest = strip_anchor(&copy[0][k.colon + 1..]);
        copy[0] = format!("{}{}:{}", " ".repeat(k.start), key_text(new, k.quote), rest);
        self.lines.splice(b.end..b.end, copy);
        Ok(())
    }

    /// Rename a service key; returns nothing (use [`Doc::rename_refs_all`] for references).
    pub fn rename_key(&mut self, old: &str, new: &str) -> Result<()> {
        let (_, b) = self.locate(old)?;
        let line = &self.lines[b.start];
        let k = parse_key(line).expect("block starts with a key");
        self.lines[b.start] = format!("{}{}{}", &line[..k.start], key_text(new, k.quote), &line[k.end..]);
        Ok(())
    }

    /// Update references to service `old` in every service; returns how many were changed.
    pub fn rename_refs_all(&mut self, old: &str, new: &str) -> usize {
        let Some(sec) = self.section("services") else { return 0 };
        let mut n = 0;
        for b in self.blocks(&sec) {
            n += rename_refs_in(&mut self.lines[b.start + 1..b.end], old, new);
        }
        n
    }

    /// Set `build.dockerfile` of a service without touching anything else.
    pub fn set_dockerfile(&mut self, name: &str, path: &str) -> Result<()> {
        let (sec, b) = self.locate(name)?;
        let step = self.step(&sec, Some(&b));
        let value = scalar(path);
        let unsupported = || {
            DdfError::invalid(format!(
                "Service '{name}' builds from an alias/flow value DDF cannot change safely. Use -E to edit it."
            ))
        };
        let body_start = b.start + 1;
        let first = &self.lines[b.start];
        let fk = parse_key(first).expect("key");
        let head = value_of(first, &fk);
        if !head.is_empty() && !head.starts_with('&') {
            return Err(unsupported()); // `web: *alias` or `web: {flow}`
        }
        let base = self.lines[body_start..b.end]
            .iter()
            .find(|l| !skippable(l))
            .map_or(sec.child_indent + step, |l| indent(l));
        let pad = " ".repeat(base);
        // locate `build:` at the service's own indent
        let build_at = (body_start..b.end).find(|&j| {
            let l = &self.lines[j];
            !skippable(l) && indent(l) == base && parse_key(l).is_some_and(|k| k.name == "build")
        });
        let Some(bi) = build_at else {
            if self.lines[body_start..b.end]
                .iter()
                .any(|l| indent(l) == base && parse_key(l).is_some_and(|k| k.name == "<<"))
            {
                return Err(unsupported());
            }
            let ins = vec![format!("{pad}build:"), format!("{pad}{}dockerfile: {value}", " ".repeat(step))];
            self.lines.splice(b.end..b.end, ins);
            return Ok(());
        };
        let bk = parse_key(&self.lines[bi]).expect("key");
        let bval = value_of(&self.lines[bi], &bk);
        let comment = trailing_comment(&self.lines[bi]);
        if bval.is_empty() || bval.starts_with('&') {
            // block mapping follows
            let mut end = bi + 1;
            while end < b.end && (skippable(&self.lines[end]) || indent(&self.lines[end]) > base) {
                end += 1;
            }
            while end > bi + 1 && skippable(&self.lines[end - 1]) {
                end -= 1;
            }
            let child =
                self.lines[bi + 1..end].iter().find(|l| !skippable(l)).map_or(base + step, |l| indent(l));
            if let Some(di) = (bi + 1..end).find(|&j| {
                let l = &self.lines[j];
                !skippable(l) && indent(l) == child && parse_key(l).is_some_and(|k| k.name == "dockerfile")
            }) {
                let dk = parse_key(&self.lines[di]).expect("key");
                let cm = trailing_comment(&self.lines[di]);
                self.lines[di] = format!("{}: {value}{cm}", &self.lines[di][..dk.end]);
            } else {
                self.lines.insert(end, format!("{}dockerfile: {value}", " ".repeat(child)));
            }
            Ok(())
        } else if bval.starts_with('*') {
            // `build: *ctx`  ->  merge the alias, then override the dockerfile
            let ind = " ".repeat(base + step);
            self.lines[bi] = format!("{pad}build:{comment}");
            self.insert_lines(bi + 1, vec![format!("{ind}<<: {bval}"), format!("{ind}dockerfile: {value}")]);
            Ok(())
        } else if bval.starts_with('{')
            || bval.starts_with('[')
            || bval.starts_with('|')
            || bval.starts_with('>')
        {
            Err(unsupported())
        } else {
            // shorthand `build: ./dir` -> mapping form keeping the context
            let ind = " ".repeat(base + step);
            self.lines[bi] = format!("{pad}build:{comment}");
            self.insert_lines(
                bi + 1,
                vec![format!("{ind}context: {bval}"), format!("{ind}dockerfile: {value}")],
            );
            Ok(())
        }
    }
}

fn dedent(l: &str, n: usize) -> String {
    let k = indent(l).min(n);
    l[k..].to_string()
}

fn key_text(name: &str, quote: Option<char>) -> String {
    match quote {
        Some(q) => format!("{q}{name}{q}"),
        None => name.to_string(),
    }
}

fn strip_anchor(rest: &str) -> String {
    let t = rest.trim_start();
    if t.starts_with('&') {
        let after = t.find(char::is_whitespace).map_or("", |i| &t[i..]);
        if after.trim().is_empty() {
            String::new()
        } else {
            after.to_string()
        }
    } else {
        rest.to_string()
    }
}

fn trailing_comment(line: &str) -> String {
    let mut prev = ' ';
    let mut quote: Option<char> = None;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if (c == '"' || c == '\'') && prev.is_whitespace() {
                    quote = Some(c);
                } else if c == '#' && prev.is_whitespace() && i > 0 {
                    return format!(" {}", &line[i..]);
                }
            }
        }
        prev = c;
    }
    String::new()
}

/// Turn user text into lines for service `name` at `pad` spaces of indentation.
fn normalize_block(name: &str, text: &str, pad: usize, step: usize) -> Result<Vec<String>> {
    if text.contains('\t') && text.lines().any(|l| l.starts_with('\t')) {
        return Err(DdfError::Yaml("YAML does not allow tabs for indentation.".into()));
    }
    let norm = text.replace("\r\n", "\n");
    let mut lines: Vec<&str> = norm.split('\n').collect();
    while lines.last().is_some_and(|l| is_blank(l)) {
        lines.pop();
    }
    while lines.first().is_some_and(|l| is_blank(l)) {
        lines.remove(0);
    }
    let p = " ".repeat(pad);
    let Some(fi) = lines.iter().position(|l| !skippable(l)) else {
        return Ok(vec![format!("{p}{name}: {{}}")]);
    };
    let fkey = parse_key(lines[fi]);
    let base = indent(lines[fi]);
    if fkey.as_ref().is_some_and(|k| k.name == name) {
        return Ok(lines.iter().map(|l| format!("{p}{}", dedent(l, base)).trim_end().to_string()).collect());
    }
    // body only
    let min = lines.iter().filter(|l| !skippable(l)).map(|l| indent(l)).min().unwrap_or(0);
    let content: Vec<&&str> = lines.iter().filter(|l| !skippable(l)).collect();
    if content.len() == 1 && fkey.is_none() {
        return Ok(vec![format!("{p}{name}: {}", lines[fi].trim())]);
    }
    let inner = " ".repeat(pad + step);
    let mut out = vec![format!("{p}{name}:")];
    out.extend(lines.iter().map(|l| {
        if is_blank(l) {
            String::new()
        } else {
            format!("{inner}{}", dedent(l, min)).trim_end().to_string()
        }
    }));
    Ok(out)
}

// ------------------------------------------------------------ reference renaming

enum Ctx {
    None,
    Deps { indent: usize, child: Option<usize> },
    List { indent: usize },
    Extends { indent: usize, skip: bool },
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// Replace whole-word `old` tokens inside `line[from..]`; with `first_only` a token that
/// directly follows a `:` (the alias part of `svc:alias`) is left alone.
fn replace_tokens(line: &mut String, from: usize, old: &str, new: &str, first_only: bool) -> usize {
    let (head, tail) = line.split_at(from);
    let chars: Vec<(usize, char)> = tail.char_indices().collect();
    let mut out = String::from(head);
    let mut n = 0;
    let mut i = 0;
    let mut prev_sig = ' ';
    while i < chars.len() {
        let (pos, c) = chars[i];
        if is_name_char(c) {
            let mut j = i;
            while j < chars.len() && is_name_char(chars[j].1) {
                j += 1;
            }
            let end = chars.get(j).map_or(tail.len(), |x| x.0);
            let tok = &tail[pos..end];
            let before_ok = i == 0 || matches!(chars[i - 1].1, '[' | ',' | ' ' | '"' | '\'' | '{' | '-');
            let alias_part = first_only && prev_sig == ':';
            if tok == old && before_ok && !alias_part {
                out.push_str(new);
                n += 1;
            } else {
                out.push_str(tok);
            }
            prev_sig = tok.chars().last().unwrap_or(' ');
            i = j;
        } else {
            out.push(c);
            if !c.is_whitespace() {
                prev_sig = c;
            }
            i += 1;
        }
    }
    *line = out;
    n
}

fn rename_item(line: &mut String, old: &str, new: &str) -> usize {
    let ind = indent(line);
    let t = &line[ind..];
    let Some(rest) = t.strip_prefix("- ") else { return 0 };
    let skip = ind + 2 + (rest.len() - rest.trim_start().len());
    replace_tokens(line, skip, old, new, true).min(1)
}

fn rename_refs_in(lines: &mut [String], old: &str, new: &str) -> usize {
    let mut n = 0;
    let Some(base) = lines.iter().find(|l| !skippable(l)).map(|l| indent(l)) else { return 0 };
    let mut ctx = Ctx::None;
    for i in 0..lines.len() {
        if skippable(&lines[i]) {
            continue;
        }
        let ind = indent(&lines[i]);
        let is_item = lines[i].trim_start().starts_with("- ");
        match &ctx {
            Ctx::Deps { indent: ci, .. } | Ctx::List { indent: ci } | Ctx::Extends { indent: ci, .. } => {
                if ind < *ci || (ind == *ci && !is_item) {
                    ctx = Ctx::None;
                }
            }
            Ctx::None => {}
        }
        match &mut ctx {
            Ctx::Deps { child, .. } => {
                if is_item {
                    n += rename_item(&mut lines[i], old, new);
                } else if let Some(k) = parse_key(&lines[i]) {
                    let c = *child.get_or_insert(ind);
                    if ind == c && k.name == old {
                        let l = &lines[i];
                        lines[i] = format!("{}{}{}", &l[..k.start], key_text(new, k.quote), &l[k.end..]);
                        n += 1;
                    }
                }
                continue;
            }
            Ctx::List { .. } => {
                if is_item {
                    n += rename_item(&mut lines[i], old, new);
                }
                continue;
            }
            Ctx::Extends { skip, .. } => {
                if !*skip {
                    if let Some(k) = parse_key(&lines[i]) {
                        if k.name == "service" && value_of(&lines[i], &k).trim_matches(['"', '\'']) == old {
                            n += replace_tokens(&mut lines[i], k.colon + 1, old, new, false);
                        }
                    }
                }
                continue;
            }
            Ctx::None => {}
        }
        if ind != base || is_item {
            continue;
        }
        let Some(k) = parse_key(&lines[i]) else { continue };
        let value = value_of(&lines[i], &k);
        match k.name.as_str() {
            "depends_on" => {
                if value.is_empty() {
                    ctx = Ctx::Deps { indent: ind, child: None };
                } else if value.starts_with('[') || value.starts_with('{') {
                    n += replace_tokens(&mut lines[i], k.colon + 1, old, new, false);
                }
            }
            "links" | "volumes_from" => {
                if value.is_empty() {
                    ctx = Ctx::List { indent: ind };
                } else if value.starts_with('[') {
                    n += replace_tokens(&mut lines[i], k.colon + 1, old, new, true);
                }
            }
            "network_mode" | "ipc" | "pid" => {
                if value.trim_matches(['"', '\'']) == format!("service:{old}") {
                    let at = lines[i].rfind(old).unwrap_or(0);
                    let l = &lines[i];
                    lines[i] = format!("{}{new}{}", &l[..at], &l[at + old.len()..]);
                    n += 1;
                }
            }
            "extends" => {
                if value.is_empty() {
                    let skip = lines[i + 1..]
                        .iter()
                        .take_while(|l| skippable(l) || indent(l) > ind)
                        .any(|l| parse_key(l).is_some_and(|k| k.name == "file"));
                    ctx = Ctx::Extends { indent: ind, skip };
                } else if value.trim_matches(['"', '\'']) == old {
                    n += replace_tokens(&mut lines[i], k.colon + 1, old, new, false);
                }
            }
            _ => {}
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    const GELF: &str = "\
# top comment
x-logging-gelf: &logging-gelf
  driver: gelf
  options:
    gelf-address: udp://222.222.222.5:12201
    tag: '{{.Name}}'

x-common: &common
  restart: unless-stopped   # keep alive

services:
  # the web tier
  web:
    <<: *common
    image: nginx
    logging: *logging-gelf
    depends_on:
      - api
    links: [api:backend, db]
    ports:
      - \"8080:80\"   # public

  api:
    <<: *common
    build: ./api
    logging: *logging-gelf
    depends_on:
      db:
        condition: service_healthy
    network_mode: \"service:db\"

  db:
    image: postgres
    logging: *logging-gelf
    environment:
      - A=1

volumes:
  data: {}
";

    fn doc() -> Doc {
        Doc::parse(GELF)
    }

    /// Everything outside `needle` must be unchanged.
    fn assert_anchors_intact(t: &str) {
        for must in [
            "x-logging-gelf: &logging-gelf",
            "    logging: *logging-gelf",
            "<<: *common",
            "# top comment",
            "restart: unless-stopped   # keep alive",
            "# the web tier",
            "- \"8080:80\"   # public",
            "volumes:\n  data: {}\n",
        ] {
            assert!(t.contains(must), "lost {must:?} in:\n{t}");
        }
    }

    #[test]
    fn round_trip_is_byte_identical() {
        assert_eq!(doc().text(), GELF);
        let crlf = GELF.replace('\n', "\r\n");
        assert_eq!(Doc::parse(&crlf).text(), crlf);
        let bom = format!("\u{feff}{GELF}");
        assert_eq!(Doc::parse(&bom).text(), bom);
        let no_nl = GELF.trim_end();
        assert_eq!(Doc::parse(no_nl).text(), no_nl);
    }

    #[test]
    fn finds_services_and_blocks() {
        assert_eq!(doc().service_names(), ["web", "api", "db"]);
        let t = doc().block_text("web").unwrap();
        assert!(t.starts_with("web:\n  <<: *common\n"), "{t}");
        assert!(t.contains("logging: *logging-gelf"));
        assert!(!t.contains("api:\n"), "block must stop before the next service");
        assert!(doc().block_text("nope").is_none());
    }

    #[test]
    fn key_parsing() {
        let k = parse_key("  \"my svc\": &a").unwrap();
        assert_eq!((k.name.as_str(), k.quote), ("my svc", Some('"')));
        assert_eq!(parse_key("  web: {}").unwrap().name, "web");
        assert_eq!(parse_key("<<: *x").unwrap().name, "<<");
        assert!(parse_key("  - web: x").is_none());
        assert!(parse_key("  # c: d").is_none());
        assert_eq!(parse_key("  image: a:b").unwrap().name, "image");
        assert!(parse_key("  http://x").is_none());
    }

    #[test]
    fn remove_keeps_anchors_and_everything_else() {
        let mut d = doc();
        d.remove_block("api").unwrap();
        let t = d.text();
        assert_eq!(d.service_names(), ["web", "db"]);
        assert_anchors_intact(&t);
        assert!(!t.contains("api:\n    <<"), "{t}");
        assert!(!t.contains("\n\n\n"), "no double blank lines:\n{t}");
    }

    #[test]
    fn remove_takes_the_comment_above() {
        let mut d = doc();
        d.remove_block("web").unwrap();
        let t = d.text();
        assert!(!t.contains("the web tier"), "{t}");
        assert!(t.contains("services:\n  api:"), "{t}");
    }

    #[test]
    fn removing_the_last_service_leaves_valid_empty_services() {
        let mut d = Doc::parse("services:\n  a:\n    image: x\nvolumes: {}\n");
        d.remove_block("a").unwrap();
        assert_eq!(d.text(), "services: {}\nvolumes: {}\n");
    }

    #[test]
    fn duplicate_copies_text_not_values() {
        let mut d = doc();
        d.duplicate_block("web", "web2").unwrap();
        let t = d.text();
        assert_eq!(d.service_names(), ["web", "web2", "api", "db"]);
        assert!(t.matches("logging: *logging-gelf").count() == 4, "aliases stay aliases:\n{t}");
        assert!(t.contains("  web2:\n    <<: *common"));
        assert_anchors_intact(&t);
    }

    #[test]
    fn duplicate_drops_the_service_anchor() {
        let mut d = Doc::parse("services:\n  a: &tpl\n    image: x\n  b:\n    <<: *tpl\n");
        d.duplicate_block("a", "a2").unwrap();
        let t = d.text();
        assert!(t.contains("  a: &tpl\n"));
        assert!(t.contains("  a2:\n    image: x"), "{t}");
        assert_eq!(t.matches("&tpl").count(), 1);
    }

    #[test]
    fn rename_key_and_all_reference_forms() {
        let mut d = doc();
        d.rename_key("db", "pg").unwrap();
        let n = d.rename_refs_all("db", "pg");
        let t = d.text();
        assert_eq!(n, 3, "links flow item, depends_on map key, network_mode:\n{t}");
        assert!(t.contains("links: [api:backend, pg]"), "{t}");
        assert!(t.contains("      pg:\n        condition: service_healthy"), "{t}");
        assert!(t.contains("network_mode: \"service:pg\""), "{t}");
        assert!(t.contains("\n  pg:\n    image: postgres"));
        assert_anchors_intact(&t);
        // list form + alias part of links untouched
        let mut d = doc();
        d.rename_key("api", "backend2").unwrap();
        assert_eq!(
            d.rename_refs_all("api", "backend2"),
            2,
            "depends_on item and the service part of `api:backend`"
        );
        let t = d.text();
        assert!(t.contains("      - backend2"), "{t}");
        assert!(t.contains("links: [backend2:backend, db]"), "{t}");
        let mut d = Doc::parse("services:\n  a:\n    links: [x:a, a]\n");
        assert_eq!(d.rename_refs_all("a", "z"), 1, "alias part `x:a` is not a service name");
        assert!(d.text().contains("[x:a, z]"), "{}", d.text());
    }

    #[test]
    fn rename_refs_handles_dash_at_parent_indent_and_extends() {
        let src = "services:\n  a:\n    image: x\n  b:\n    depends_on:\n    - a\n    volumes_from:\n      - a:ro\n    extends:\n      service: a\n    pid: service:a\n  c:\n    extends: a\n  d:\n    extends:\n      file: o.yml\n      service: a\n";
        let mut d = Doc::parse(src);
        let n = d.rename_refs_all("a", "z");
        let t = d.text();
        assert_eq!(n, 5, "{t}");
        assert!(t.contains("    - z\n"));
        assert!(t.contains("- z:ro"));
        assert!(t.contains("service: z\n"));
        assert!(t.contains("pid: service:z"));
        assert!(t.contains("    extends: z\n"));
        assert!(t.contains("      file: o.yml\n      service: a"), "other-file extends untouched:\n{t}");
    }

    #[test]
    fn replace_block_with_and_without_key_line() {
        let mut d = doc();
        d.replace_block("db", "db:\n  image: pg:17\n  logging: *logging-gelf\n").unwrap();
        let t = d.text();
        assert!(t.contains("  db:\n    image: pg:17\n    logging: *logging-gelf"), "{t}");
        assert_anchors_intact(&t);
        // body only
        let mut d = doc();
        d.replace_block("db", "image: other\nports:\n  - '1:1'").unwrap();
        assert!(d.text().contains("  db:\n    image: other\n    ports:\n      - '1:1'"), "{}", d.text());
        // single scalar/flow body
        let mut d = doc();
        d.replace_block("db", "{image: z}").unwrap();
        assert!(d.text().contains("  db: {image: z}"));
        assert!(d.replace_block("zzz", "x: 1").is_err());
        assert!(d.replace_block("db", "\timage: x").is_err());
    }

    #[test]
    fn add_block_appends_inside_services() {
        let mut d = doc();
        d.add_block("cache", Some("image: redis\n")).unwrap();
        let t = d.text();
        assert_eq!(d.service_names(), ["web", "api", "db", "cache"]);
        assert!(t.contains("      - A=1\n  cache:\n    image: redis\n\nvolumes:"), "{t}");
        assert_anchors_intact(&t);
        let mut d = Doc::parse("services: {}\n");
        d.add_block("a", None).unwrap();
        assert_eq!(d.text(), "services:\n  a: {}\n");
        let mut d = Doc::parse("name: x\n");
        d.add_block("a", Some("image: i")).unwrap();
        assert_eq!(d.text(), "name: x\n\nservices:\n  a:\n    image: i\n");
        assert!(Doc::parse("services: {a: {}}\n").add_block("b", None).is_err());
    }

    #[test]
    fn set_dockerfile_variants() {
        // shorthand
        let mut d = doc();
        d.set_dockerfile("api", "Dockerfile.dev").unwrap();
        let t = d.text();
        assert!(t.contains("    build:\n      context: ./api\n      dockerfile: Dockerfile.dev\n"), "{t}");
        assert_anchors_intact(&t);
        // mapping without dockerfile
        let mut d = Doc::parse(
            "services:\n  a:\n    build:\n      context: .\n      args:\n        X: 1\n    image: i\n",
        );
        d.set_dockerfile("a", "D").unwrap();
        assert!(
            d.text().contains("      args:\n        X: 1\n      dockerfile: D\n    image: i"),
            "{}",
            d.text()
        );
        // existing dockerfile with comment
        let mut d =
            Doc::parse("services:\n  a:\n    build:\n      dockerfile: Old # note\n      context: .\n");
        d.set_dockerfile("a", "New file").unwrap();
        assert!(d.text().contains("      dockerfile: New file # note\n"), "{}", d.text());
        // no build at all
        let mut d = Doc::parse("services:\n  a:\n    image: i\n");
        d.set_dockerfile("a", "D").unwrap();
        assert!(d.text().ends_with("    image: i\n    build:\n      dockerfile: D\n"), "{}", d.text());
        // alias build
        let mut d = Doc::parse("x-b: &b\n  context: .\nservices:\n  a:\n    build: *b\n");
        d.set_dockerfile("a", "D").unwrap();
        assert!(d.text().contains("    build:\n      <<: *b\n      dockerfile: D\n"), "{}", d.text());
        assert!(d.text().contains("x-b: &b"));
        // flow value is refused, not mangled
        let mut d = Doc::parse("services:\n  a:\n    build: {context: .}\n");
        assert!(d.set_dockerfile("a", "D").is_err());
        let mut d = Doc::parse("services:\n  a: *tpl\n");
        assert!(d.set_dockerfile("a", "D").is_err());
        // merge key without own build: refused (would override the merged build)
        let mut d = Doc::parse("services:\n  a:\n    <<: *c\n    image: i\n");
        assert!(d.set_dockerfile("a", "D").is_err());
    }

    #[test]
    fn crlf_files_stay_crlf_after_edits() {
        let mut d = Doc::parse(&GELF.replace('\n', "\r\n"));
        d.remove_block("db").unwrap();
        let t = d.text();
        assert!(t.contains("\r\n") && !t.replace("\r\n", "").contains('\n'), "mixed line endings");
    }

    #[test]
    fn scalar_quoting() {
        assert_eq!(scalar("Dockerfile.dev"), "Dockerfile.dev");
        assert_eq!(scalar("C:\\x\\Dockerfile"), "C:\\x\\Dockerfile");
        assert_eq!(scalar("../Dockerfile"), "../Dockerfile");
        assert_eq!(scalar("a b"), "a b");
        assert_eq!(scalar("a: b"), "'a: b'");
        assert_eq!(scalar("x #y"), "'x #y'");
        assert_eq!(scalar("*x"), "'*x'");
        assert_eq!(scalar(""), "''");
        assert_eq!(scalar("it's: x"), "'it''s: x'");
    }
}
