//! Decides whether everything after the signed bytes is something the checker can account for. The bytes are read update by
//! update: objects, a cross-reference section that lists each of them once and points exactly at it, "startxref", "%%EOF".
//! Anything else, and any trailer that moves the catalog, is not judged further; the caller treats the file as changed.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::collections::{BTreeSet, HashMap, HashSet};

use lazy_pdf_syntax::{Dict, Document, EntryKind, Lexer, Object};

const MAX_SECTIONS: usize = 256;
const MAX_ENTRIES: usize = 4_000_000;

/// What the updates list: every number they list, and those they give an object to at some point, even one a later update
/// frees. `plumbing` are the cross-reference streams and object streams they write.
pub struct Listing {
    pub touched: BTreeSet<u32>,
    pub defined: HashSet<u32>,
    pub plumbing: HashSet<u32>,
}

// Type 0 is free, 1 in use at `second` with generation `third`, 2 the member `third` of object stream `second`.
#[derive(Clone, Copy)]
struct Listed {
    number: u32,
    kind: u8,
    second: u64,
    third: u64,
}

struct Obj {
    number: u32,
    generation: u16,
    start: usize,
    is_stream: bool,
    dict: Option<Dict>,
}

struct Section {
    start: usize,
    trailer: Dict,
    entries: Vec<Listed>,
    objects: Vec<Obj>,
    stream_number: u32,
}

fn is_space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn skip_space(data: &[u8], pos: &mut usize) {
    while *pos < data.len() && is_space(data[*pos]) {
        *pos += 1;
    }
}

fn word(data: &[u8], pos: &mut usize, w: &[u8]) -> bool {
    if data[*pos..].starts_with(w)
        && data
            .get(*pos + w.len())
            .is_none_or(|c| is_space(*c) || matches!(c, b'<' | b'/' | b'[' | b'(' | b'%'))
    {
        *pos += w.len();
        true
    } else {
        false
    }
}

fn int_of(o: Option<&Object>) -> Option<i64> {
    match o {
        Some(Object::Number(n)) => n.integer(),
        _ => None,
    }
}

/// What the updates after `a` (the file cut at the end of the signed bytes) list, or none when they cannot all be placed exactly.
pub fn check(a: &mut Document, b: &mut Document) -> Option<Listing> {
    let data = b.source().to_vec();
    let a_len = a.source().len();
    if a.xref_rebuilt() || b.xref_rebuilt() || a_len > data.len() || data[..a_len] != *a.source() {
        return None;
    }
    let mut gate = Gate {
        a,
        b,
        data: &data,
        a_len,
        touched: BTreeSet::new(),
        defined: HashSet::new(),
        plumbing: HashSet::new(),
        final_entries: HashMap::new(),
        info: 0,
    };
    gate.run()
}

struct Gate<'d, 'a> {
    a: &'a mut Document,
    b: &'a mut Document,
    data: &'d [u8],
    a_len: usize,
    touched: BTreeSet<u32>,
    defined: HashSet<u32>,
    plumbing: HashSet<u32>,
    final_entries: HashMap<u32, Listed>,
    info: u32,
}

impl Gate<'_, '_> {
    fn run(&mut self) -> Option<Listing> {
        // The signed revision ends with its "%%EOF".
        let signed_end = self.data[..self.a_len]
            .iter()
            .rposition(|c| !is_space(*c))?
            + 1;
        if !self.data[..signed_end].ends_with(b"%%EOF") {
            return None;
        }
        let signed_trailer = self.a.trailer().clone();
        if !matches!(signed_trailer.get("Root"), Some(Object::Ref(_))) {
            return None;
        }
        let mut size = int_of(signed_trailer.get("Size"))?;
        let mut previous = self.a.start_xref() as i64;
        if previous <= 0 || previous as usize >= self.a_len {
            return None;
        }
        let mut pos = self.a_len;
        let mut last: Option<usize> = None;
        let mut end = self.a_len;
        let mut count = 0;
        loop {
            skip_space(self.data, &mut pos);
            if pos >= self.data.len() {
                break;
            }
            count += 1;
            if count > MAX_SECTIONS {
                return None;
            }
            let section = self.read_section(&mut pos)?;
            self.verify(&section, &signed_trailer, previous, &mut size)?;
            last = Some(section.start);
            previous = section.start as i64;
            end = pos;
        }
        // A single line end may follow the last "%%EOF" (7.5.5).
        let rest = &self.data[end..];
        if !(rest.is_empty() || rest == b"\n" || rest == b"\r" || rest == b"\r\n") {
            return None;
        }
        let last = last?;
        if self.b.start_xref() as usize != last || !self.tables() || !self.replaced() {
            return None;
        }
        Some(Listing {
            touched: std::mem::take(&mut self.touched),
            defined: std::mem::take(&mut self.defined),
            plumbing: std::mem::take(&mut self.plumbing),
        })
    }

    // The objects of an update up to its cross-reference section, which is read whole, "%%EOF" included.
    fn read_section(&mut self, pos: &mut usize) -> Option<Section> {
        let mut objects = Vec::new();
        loop {
            skip_space(self.data, pos);
            let at = *pos;
            if self.data[at..].starts_with(b"xref") {
                *pos += 4;
                return self.read_table(pos, at, objects);
            }
            let obj = self.read_object(pos)?;
            let is_xref = obj
                .dict
                .as_ref()
                .is_some_and(|d| matches!(d.get("Type"), Some(Object::Name(n)) if n.is("XRef")));
            let stream = obj.is_stream && is_xref;
            objects.push(obj);
            if stream {
                return self.read_xref_stream(pos, objects);
            }
        }
    }

    fn read_object(&mut self, pos: &mut usize) -> Option<Obj> {
        let start = *pos;
        let mut lexer = Lexer::new(self.data, start);
        let (number, generation) = lexer.read_object_header().ok()?;
        let value = lexer.read_object(true).ok()?;
        let (is_stream, dict) = match &value {
            Object::Stream(s) => {
                let length = match s.dict.get("Length") {
                    Some(Object::Number(n)) => n.integer()?,
                    Some(Object::Ref(r)) => match self.b.get(r.number).as_deref() {
                        Some(Object::Number(n)) => n.integer()?,
                        _ => return None,
                    },
                    _ => return None,
                };
                let begin = s.data_offset?;
                lexer.pos = begin.checked_add(usize::try_from(length).ok()?)?;
                if lexer.pos > self.data.len() {
                    return None;
                }
                if lexer.read_keyword() != b"endstream" {
                    return None;
                }
                (true, Some(s.dict.clone()))
            }
            Object::Dict(d) => (false, Some(d.clone())),
            _ => (false, None),
        };
        if lexer.read_keyword() != b"endobj" {
            return None;
        }
        *pos = lexer.pos;
        Some(Obj {
            number,
            generation,
            start,
            is_stream,
            dict,
        })
    }

    fn read_table(&mut self, pos: &mut usize, start: usize, objects: Vec<Obj>) -> Option<Section> {
        let data = self.data;
        let mut entries = Vec::new();
        skip_space(data, pos);
        while !word(data, pos, b"trailer") {
            let first = unsigned(data, pos)?;
            skip_space(data, pos);
            let count = unsigned(data, pos)?;
            skip_space(data, pos);
            if first.checked_add(count)? > u64::from(lazy_pdf_syntax::MAX_OBJECT_NUMBER) + 1
                || count.checked_mul(20)? > (data.len() - *pos) as u64
            {
                return None;
            }
            for i in 0..count {
                let entry = table_entry(data, *pos, first + i)?;
                *pos += 20;
                if entry.number > 0 {
                    entries.push(entry);
                }
                if entries.len() > MAX_ENTRIES {
                    return None;
                }
            }
            skip_space(data, pos);
        }
        skip_space(data, pos);
        let mut lexer = Lexer::new(data, *pos);
        let Object::Dict(trailer) = lexer.read_object(false).ok()? else {
            return None;
        };
        *pos = lexer.pos;
        self.tail(pos, start, trailer, entries, objects, 0)
    }

    fn read_xref_stream(&mut self, pos: &mut usize, mut objects: Vec<Obj>) -> Option<Section> {
        let obj = objects.last()?;
        let (number, start) = (obj.number, obj.start);
        let trailer = obj.dict.clone()?;
        // The stream is read through the document, which knows its length and filters.
        let stream = match self.b.get(number).as_deref() {
            Some(Object::Stream(s)) => s.clone(),
            _ => return None,
        };
        let bytes = self.b.stream_data(&stream).ok()?;
        let w: Vec<usize> = match trailer.get("W") {
            Some(Object::Array(items)) if items.len() == 3 => items
                .iter()
                .map(|i| int_of(Some(i)).and_then(|v| usize::try_from(v).ok()))
                .collect::<Option<_>>()?,
            _ => return None,
        };
        if w.iter().any(|x| *x > 8) || w[1] == 0 {
            return None;
        }
        let size = int_of(trailer.get("Size"))?;
        let index: Vec<i64> = match trailer.get("Index") {
            Some(Object::Array(items)) => items
                .iter()
                .map(|i| int_of(Some(i)))
                .collect::<Option<_>>()?,
            None => vec![0, size],
            _ => return None,
        };
        if !index.len().is_multiple_of(2) {
            return None;
        }
        let row = w[0] + w[1] + w[2];
        let mut at = 0usize;
        let mut entries = Vec::new();
        for pair in index.chunks(2) {
            let (first, count) = (pair[0], pair[1]);
            if first < 0
                || count < 0
                || first + count > i64::from(lazy_pdf_syntax::MAX_OBJECT_NUMBER) + 1
            {
                return None;
            }
            for i in 0..count {
                let chunk = bytes.get(at..at.checked_add(row)?)?;
                at += row;
                let field = |from: usize, len: usize| {
                    chunk[from..from + len]
                        .iter()
                        .fold(0u64, |v, b| (v << 8) | u64::from(*b))
                };
                let kind = if w[0] == 0 { 1 } else { field(0, w[0]) };
                let entry = Listed {
                    number: (first + i) as u32,
                    kind: u8::try_from(kind).ok().filter(|k| *k <= 2)?,
                    second: field(w[0], w[1]),
                    third: field(w[0] + w[1], w[2]),
                };
                if entry.number > 0 {
                    entries.push(entry);
                }
                if entries.len() > MAX_ENTRIES {
                    return None;
                }
            }
        }
        if at != bytes.len() {
            return None;
        }
        self.tail(
            pos,
            start,
            trailer,
            entries,
            std::mem::take(&mut objects),
            number,
        )
    }

    // "startxref", where the section starts, and "%%EOF".
    fn tail(
        &mut self,
        pos: &mut usize,
        start: usize,
        trailer: Dict,
        entries: Vec<Listed>,
        objects: Vec<Obj>,
        stream_number: u32,
    ) -> Option<Section> {
        let data = self.data;
        skip_space(data, pos);
        if !word(data, pos, b"startxref") {
            return None;
        }
        skip_space(data, pos);
        if unsigned(data, pos)? != start as u64 {
            return None;
        }
        skip_space(data, pos);
        if !data[*pos..].starts_with(b"%%EOF") {
            return None;
        }
        *pos += 5;
        Some(Section {
            start,
            trailer,
            entries,
            objects,
            stream_number,
        })
    }

    fn verify(
        &mut self,
        section: &Section,
        signed: &Dict,
        previous: i64,
        size: &mut i64,
    ) -> Option<()> {
        let trailer = &section.trailer;
        if int_of(trailer.get("Prev"))? != previous {
            return None;
        }
        let new_size = int_of(trailer.get("Size"))?;
        // The catalog and encryption are the signed revision's own. Information may be added where there was none, but as
        // an object of this update, which the rules then judge: a direct dictionary or an old object touches nothing.
        for key in ["Root", "Info", "Encrypt"] {
            let (was, now) = (signed.get(key), trailer.get(key));
            if key == "Info" && was.is_none() && now.is_some() {
                self.new_info(now?, section)?;
                continue;
            }
            if was != now {
                return None;
            }
        }
        if !same_id(signed, trailer) {
            return None;
        }
        const TRAILER_KEYS: [&str; 6] = ["Size", "Prev", "Root", "Info", "Encrypt", "ID"];
        const STREAM_KEYS: [&str; 6] = ["Type", "W", "Index", "Filter", "DecodeParms", "Length"];
        for (key, value) in trailer.live_entries() {
            let key = key.text();
            if TRAILER_KEYS.contains(&key.as_str())
                || (section.stream_number > 0 && STREAM_KEYS.contains(&key.as_str()))
            {
                continue;
            }
            if key == "XRefStm" || signed.get(&key) != Some(value) {
                return None;
            }
        }
        let mut listed = HashSet::new();
        for entry in &section.entries {
            if !listed.insert(entry.number) {
                return None;
            }
        }
        // The size is the first number nothing in the file has (7.5.5).
        let top = i64::from(listed.iter().copied().max().unwrap_or(0))
            .max(i64::from(section.stream_number));
        if new_size != (*size).max(top + 1) {
            return None;
        }
        *size = new_size;
        if !objects_listed(section) || !self.members_listed(section) {
            return None;
        }
        if section.stream_number > 0 {
            self.plumbing.insert(section.stream_number);
        }
        for entry in &section.entries {
            self.final_entries.insert(entry.number, *entry);
            self.touched.insert(entry.number);
            if entry.kind != 0 {
                self.defined.insert(entry.number);
            }
        }
        Some(())
    }

    // A reference to an object this update gives, or the one an earlier update gave.
    fn new_info(&mut self, info: &Object, section: &Section) -> Option<()> {
        let Object::Ref(r) = info else {
            return None;
        };
        let was_free = self
            .a
            .entry(r.number)
            .is_none_or(|e| e.kind == EntryKind::Free);
        let given = r.number == self.info
            || (section
                .entries
                .iter()
                .any(|e| e.number == r.number && e.kind != 0)
                && was_free);
        if !given {
            return None;
        }
        self.info = r.number;
        Some(())
    }

    // Every member of an object stream the update writes is listed as that member, and nothing else is listed as one.
    fn members_listed(&mut self, section: &Section) -> bool {
        let mut expected: HashSet<(u32, u64, u64)> = HashSet::new();
        for o in &section.objects {
            if !o.is_stream
                || !matches!(o.dict.as_ref().and_then(|d| d.get("Type")), Some(Object::Name(n)) if n.is("ObjStm"))
            {
                continue;
            }
            let d = o.dict.as_ref();
            let (Some(count), Some(first)) = (
                d.and_then(|d| int_of(d.get("N"))),
                d.and_then(|d| int_of(d.get("First"))),
            ) else {
                return false;
            };
            if d.is_some_and(|d| d.contains_key("Extends")) {
                return false;
            }
            let Some(Object::Stream(stream)) = self.b.get(o.number).as_deref().cloned() else {
                return false;
            };
            let Ok(bytes) = self.b.stream_data(&stream) else {
                return false;
            };
            let Some(members) = members(&bytes, count, first) else {
                return false;
            };
            for (k, number) in members.iter().enumerate() {
                if *number == o.number {
                    return false;
                }
                expected.insert((*number, u64::from(o.number), k as u64));
            }
            self.plumbing.insert(o.number);
        }
        let found: Vec<(u32, u64, u64)> = section
            .entries
            .iter()
            .filter(|e| e.kind == 2)
            .map(|e| (e.number, e.second, e.third))
            .collect();
        found.len() == expected.len() && found.iter().all(|f| expected.contains(f))
    }

    // What the document made of the tables is what the read found: no entry moved, none repaired, the chain intact.
    fn tables(&mut self) -> bool {
        for (number, entry) in &self.final_entries {
            let Some(now) = self.b.entry(*number) else {
                return false;
            };
            let same = match entry.kind {
                0 => now.kind == EntryKind::Free,
                1 => {
                    now.kind == EntryKind::InUse
                        && now.offset == entry.second
                        && u64::from(now.generation) == entry.third
                }
                _ => {
                    now.kind == EntryKind::Compressed
                        && u64::from(now.stream_number) == entry.second
                }
            };
            if !same {
                return false;
            }
        }
        let numbers: HashSet<u32> = self
            .a
            .object_numbers()
            .into_iter()
            .chain(self.b.object_numbers())
            .collect();
        for n in numbers {
            if !self.final_entries.contains_key(&n) {
                let (x, y) = (self.a.entry(n), self.b.entry(n));
                if x.map(|e| (e.kind, e.offset, e.generation, e.stream_number))
                    != y.map(|e| (e.kind, e.offset, e.generation, e.stream_number))
                {
                    return false;
                }
            }
        }
        true
    }

    // The copy of an object the update replaces or frees must itself be exact: another reader may take its odd bytes for
    // something else, and the update then "changes" it into what this reader saw all along.
    fn replaced(&mut self) -> bool {
        let touched: Vec<u32> = self.touched.iter().copied().collect();
        for number in touched {
            let Some(entry) = self.a.entry(number) else {
                continue;
            };
            match entry.kind {
                EntryKind::InUse => {
                    if entry.offset as usize >= self.a_len {
                        return false;
                    }
                    let mut lexer = Lexer::new(&self.data[..self.a_len], entry.offset as usize);
                    match lexer.read_object_header() {
                        Ok((n, _)) if n == number => {}
                        _ => return false,
                    }
                }
                EntryKind::Compressed => {
                    let stream_number = entry.stream_number;
                    let Some(Object::Stream(s)) = self.a.get(stream_number).as_deref().cloned()
                    else {
                        return false;
                    };
                    let (Some(count), Some(first)) =
                        (int_of(s.dict.get("N")), int_of(s.dict.get("First")))
                    else {
                        return false;
                    };
                    let Ok(bytes) = self.a.stream_data(&s) else {
                        return false;
                    };
                    if members(&bytes, count, first).is_none() {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }
}

fn unsigned(data: &[u8], pos: &mut usize) -> Option<u64> {
    let start = *pos;
    let mut value: u64 = 0;
    while *pos < data.len() && data[*pos].is_ascii_digit() {
        value = value
            .checked_mul(10)?
            .checked_add(u64::from(data[*pos] - b'0'))?;
        *pos += 1;
    }
    (*pos > start && *pos - start <= 18).then_some(value)
}

// Twenty bytes: ten digits, a space, five digits, a space, n or f, and a two-byte line end (7.5.4).
fn table_entry(data: &[u8], at: usize, number: u64) -> Option<Listed> {
    let e = data.get(at..at + 20)?;
    if e[10] != b' '
        || e[16] != b' '
        || !e[..10].iter().all(u8::is_ascii_digit)
        || !e[11..16].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let digits = |s: &[u8]| s.iter().fold(0u64, |v, d| v * 10 + u64::from(d - b'0'));
    let (offset, generation) = (digits(&e[..10]), digits(&e[11..16]));
    if !matches!(
        (e[18], e[19]),
        (b' ', b'\n') | (b' ', b'\r') | (b'\r', b'\n')
    ) || generation > 65535
    {
        return None;
    }
    let number = u32::try_from(number).ok()?;
    match e[17] {
        b'n' => Some(Listed {
            number,
            kind: 1,
            second: offset,
            third: generation,
        }),
        b'f' => Some(Listed {
            number,
            kind: 0,
            second: offset,
            third: generation,
        }),
        _ => None,
    }
}

// An update changes the second string of /ID and keeps the first (14.4).
fn same_id(before: &Dict, after: &Dict) -> bool {
    let pair = |d: &Dict| match d.get("ID") {
        Some(Object::Array(items)) if items.len() == 2 => Some(items[0].clone()),
        _ => None,
    };
    match (before.get("ID"), after.get("ID")) {
        (None, None) => true,
        (Some(_), Some(_)) => pair(before).is_some() && pair(before) == pair(after),
        _ => false,
    }
}

// Each entry in use leads to an "N G obj" of this update with the same number and generation, and each object is listed once.
fn objects_listed(section: &Section) -> bool {
    let by_start: HashMap<usize, &Obj> = section.objects.iter().map(|o| (o.start, o)).collect();
    let mut matched = 0;
    for entry in section.entries.iter().filter(|e| e.kind == 1) {
        let Some(o) = usize::try_from(entry.second)
            .ok()
            .and_then(|s| by_start.get(&s))
        else {
            return false;
        };
        if o.number != entry.number || u64::from(o.generation) != entry.third {
            return false;
        }
        matched += 1;
    }
    matched == section.objects.len()
}

// The numbers an object stream holds, from the pairs at its start.
fn members(data: &[u8], count: i64, first: i64) -> Option<Vec<u32>> {
    if count < 0 || first < 0 || first as usize > data.len() || count > 1_000_000 {
        return None;
    }
    let mut lexer = Lexer::new(&data[..first as usize], 0);
    let mut numbers = Vec::new();
    for _ in 0..count {
        let n = lexer.try_read_unsigned()?;
        let offset = lexer.try_read_unsigned()?;
        if n > i64::from(lazy_pdf_syntax::MAX_OBJECT_NUMBER)
            || first.checked_add(offset)? as usize > data.len()
        {
            return None;
        }
        numbers.push(n as u32);
    }
    Some(numbers)
}
