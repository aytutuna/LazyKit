//! A checker that reads a linearized file the way a viewer would, from its bytes and hint tables (ISO 32000-1 Annex F),
//! after the reference's LinearizerKit.Verify.

use std::collections::{BTreeMap, HashMap, HashSet};

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Object};

fn text_of(file: &[u8]) -> String {
    file.iter()
        .map(|&b| if b < 0x80 { b as char } else { '?' })
        .collect()
}

/// The start of every "N 0 obj" at the head of a line.
fn object_starts(file: &[u8]) -> BTreeMap<usize, u32> {
    let mut starts = BTreeMap::new();
    let mut at = 0;
    while at < file.len() {
        let line_start = at == 0 || file[at - 1] == b'\n';
        if line_start && file[at].is_ascii_digit() {
            let digits = file[at..].iter().take_while(|b| b.is_ascii_digit()).count();
            if file[at + digits..].starts_with(b" 0 obj\n") {
                let number = std::str::from_utf8(&file[at..at + digits]).unwrap();
                if let Ok(number) = number.parse() {
                    starts.insert(at, number);
                }
            }
        }
        at += 1;
    }
    starts
}

fn numbers_after(text: &str, key: &str, count: usize) -> Vec<i64> {
    let at = text.find(key).unwrap_or_else(|| panic!("{key}")) + key.len();
    text[at..]
        .split(|c: char| !c.is_ascii_digit())
        .filter(|w| !w.is_empty())
        .take(count)
        .map(|w| w.parse().unwrap())
        .collect()
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl BitReader<'_> {
    fn read(&mut self, bits: i64) -> i64 {
        let mut value = 0i64;
        for _ in 0..bits {
            value = value << 1 | i64::from(self.data[self.bit >> 3] >> (7 - (self.bit & 7)) & 1);
            self.bit += 1;
        }
        value
    }

    fn align(&mut self) {
        self.bit = (self.bit + 7) & !7;
    }

    fn position(&self) -> usize {
        self.bit.div_ceil(8)
    }
}

/// Checks the parameters, both cross-reference sections against the real object positions, and the hint tables
/// against the pages. Returns the parameters.
pub fn verify(file: &[u8], password: Option<&str>) -> HashMap<&'static str, i64> {
    let text = text_of(file);
    let starts = object_starts(file);
    let offset_of: HashMap<u32, usize> = starts.iter().map(|(o, n)| (*n, *o)).collect();

    let lin_at = text
        .find("/Linearized 1 /L ")
        .expect("linearization dictionary");
    let numbers = numbers_after(&text[lin_at..], "/Linearized 1 /L ", 7);
    let mut parameters = HashMap::new();
    for (name, value) in ["L", "H0", "H1", "O", "E", "N", "T"]
        .into_iter()
        .zip(&numbers)
    {
        parameters.insert(name, *value);
    }
    assert_eq!(parameters["L"], file.len() as i64);
    assert!(lin_at < *starts.keys().nth(1).unwrap());

    let sections: Vec<usize> = text.match_indices("\nxref\n").map(|(i, _)| i + 1).collect();
    assert_eq!(sections.len(), 2);
    let (first, main) = (sections[0], sections[1]);
    assert!(
        text.ends_with(&format!("startxref\n{first}\n%%EOF\n")),
        "{first} {:?}",
        &text[text.len() - 60..]
    );
    let header = |at: usize| -> (i64, i64) {
        let line = text[at + 5..].lines().next().unwrap();
        let mut parts = line.split(' ');
        (
            parts.next().unwrap().parse().unwrap(),
            parts.next().unwrap().parse().unwrap(),
        )
    };
    let (main_first, main_count) = header(main);
    let (first_first, first_count) = header(first);
    assert_eq!(
        parameters["T"],
        (main + "xref\n".len() + format!("0 {main_count}").len()) as i64
    );
    assert_eq!(file[parameters["T"] as usize], b'\n');
    assert_eq!(main_first, 0);
    assert_eq!(main_count, first_first);

    let first_trailer = &text[first..];
    let trailer_end = first_trailer
        .find("\nstartxref\n0\n%%EOF\n")
        .expect("first trailer");
    let trailer = &first_trailer[..trailer_end];
    assert!(trailer.contains(&format!("/Size {}", main_count + first_count)));
    assert_eq!(numbers_after(trailer, "/Prev ", 1)[0], main as i64);
    assert!(text[main..].contains(&format!("/Size {main_count}")));

    let check_entries = |section: usize, first_number: i64, count: i64, free_first: bool| {
        let line_end = text[section..].find('\n').unwrap() + 1;
        let after_head = section + line_end + text[section + line_end..].find('\n').unwrap() + 1;
        for i in 0..count {
            let at = after_head + 20 * i as usize;
            let entry = &text[at..at + 20];
            if free_first && i == 0 {
                assert_eq!(entry, "0000000000 65535 f \n");
                continue;
            }
            assert!(entry.ends_with(" 00000 n \n"), "{entry:?}");
            let number = (first_number + i) as u32;
            assert_eq!(
                offset_of[&number],
                entry[..10].parse::<usize>().unwrap(),
                "object {number}"
            );
        }
    };
    assert_eq!(*starts.values().next().unwrap() as i64, first_first);
    check_entries(first, first_first, first_count, false);
    check_entries(main, 0, main_count, true);

    let hint_at = parameters["H0"] as usize;
    assert!(starts.contains_key(&hint_at));
    assert!(starts.contains_key(&(hint_at + parameters["H1"] as usize)));
    assert!(
        text[hint_at..]
            .split_once('\n')
            .unwrap()
            .1
            .starts_with("<</S ")
    );

    let mut document = Document::open_with(
        file.to_vec(),
        Box::new(StandardFilters),
        Some(Box::new(lazy_pdf_crypt::PasswordOpener(
            password.map(str::to_string),
        ))),
    )
    .unwrap();
    assert!(document.is_linearized());
    let pages = document.pages();
    assert_eq!(parameters["N"], pages.len() as i64);
    assert_eq!(parameters["O"], i64::from(pages[0].reference.number));
    verify_hints(&mut document, &starts, &offset_of, &parameters, main);
    parameters
}

fn verify_hints(
    document: &mut Document,
    starts: &BTreeMap<usize, u32>,
    offset_of: &HashMap<u32, usize>,
    lin: &HashMap<&str, i64>,
    main_at: usize,
) {
    let next = |start: usize| {
        starts
            .range(start + 1..)
            .next()
            .map_or(main_at, |(o, _)| *o)
    };
    let length_of = |number: u32| (next(offset_of[&number]) - offset_of[&number]) as i64;
    let hint_number = starts[&(lin["H0"] as usize)];
    let hint = match &*document.get(hint_number).expect("hint stream") {
        Object::Stream(s) => s.clone(),
        _ => panic!("hint stream"),
    };
    let data = document.raw_data(&hint);
    let shared_at = document.integer_of(&hint.dict, "S").unwrap() as usize;
    let hint_length = lin["H1"];

    let mut r = BitReader {
        data: &data,
        bit: 0,
    };
    let min_objects = r.read(32);
    let first_at = r.read(32);
    let bits_objects = r.read(16);
    let min_length = r.read(32);
    let bits_length = r.read(16);
    let min_offset = r.read(32);
    let bits_offset = r.read(16);
    let min_content = r.read(32);
    let bits_content = r.read(16);
    let bits_count = r.read(16);
    let bits_id = r.read(16);
    assert_eq!(r.read(16), 0);
    r.read(16);

    let pages = lin["N"] as usize;
    let mut column = |bits: i64, least: i64| -> Vec<i64> {
        let values = (0..pages).map(|_| least + r.read(bits)).collect();
        r.align();
        values
    };
    let objects = column(bits_objects, min_objects);
    let lengths = column(bits_length, min_length);
    let counts = column(bits_count, 0);
    let ids: Vec<Vec<usize>> = counts
        .iter()
        .map(|&c| (0..c).map(|_| r.read(bits_id) as usize).collect())
        .collect();
    r.align();
    let offsets = {
        let values: Vec<i64> = (0..pages)
            .map(|_| min_offset + r.read(bits_offset))
            .collect();
        r.align();
        values
    };
    let spans = {
        let values: Vec<i64> = (0..pages)
            .map(|_| min_content + r.read(bits_content))
            .collect();
        r.align();
        values
    };
    assert_eq!(shared_at, r.position());

    let shared_first = r.read(32);
    let shared_first_at = r.read(32);
    let shared_first_page = r.read(32) as usize;
    let shared_total = r.read(32) as usize;
    assert_eq!(r.read(16), 0);
    let min_group = r.read(32);
    let bits_group = r.read(16);
    let groups: Vec<i64> = (0..shared_total)
        .map(|_| min_group + r.read(bits_group))
        .collect();
    r.align();
    for _ in 0..shared_total {
        assert_eq!(r.read(1), 0);
    }
    r.align();
    if let Some(outline_at) = document.integer_of(&hint.dict, "O") {
        assert_eq!(outline_at as usize, r.position());
        let first = r.read(32);
        let start = r.read(32) + hint_length;
        let count = r.read(32);
        let length = r.read(32);
        let catalog = document.catalog().unwrap();
        let Some(Object::Ref(outlines)) = catalog.as_dict().unwrap().get("Outlines") else {
            panic!("outlines")
        };
        assert_eq!(i64::from(outlines.number), first);
        assert_eq!(offset_of[&(first as u32)] as i64, start);
        let inside = starts
            .keys()
            .filter(|&&s| s as i64 >= start && (s as i64) < start + length)
            .count();
        assert_eq!(count as usize, inside);
    }
    assert_eq!(data.len(), r.position());

    // Page ranges follow each other from the first page's object (offsets in the tables leave out the hint stream).
    let list = document.pages();
    let mut page_start = vec![0i64; pages];
    page_start[0] = first_at + hint_length;
    assert_eq!(offset_of[&(lin["O"] as u32)] as i64, page_start[0]);
    for p in 1..pages {
        page_start[p] = page_start[p - 1] + lengths[p - 1];
    }
    assert_eq!(lin["E"], page_start[0] + lengths[0]);
    if pages > 1 {
        assert_eq!(offset_of[&list[1].reference.number] as i64, lin["E"]);
    }

    // The groups: the first page's objects one by one, then the shared section's.
    let mut group_object = vec![0u32; groups.len()];
    let mut cursor = page_start[0];
    for (g, &size) in groups.iter().enumerate() {
        if g == shared_first_page {
            cursor = shared_first_at + hint_length;
        }
        let number = *starts
            .get(&(cursor as usize))
            .unwrap_or_else(|| panic!("group {g}"));
        assert_eq!(size, length_of(number));
        group_object[g] = number;
        cursor += size;
    }
    if shared_total > shared_first_page {
        assert_eq!(shared_first, i64::from(group_object[shared_first_page]));
    }

    for p in 0..pages {
        let end = page_start[p] + lengths[p];
        let inside: Vec<u32> = starts
            .iter()
            .filter(|(s, _)| **s as i64 >= page_start[p] && (**s as i64) < end)
            .map(|(_, n)| *n)
            .collect();
        assert_eq!(objects[p] as usize, inside.len(), "page {p}");
        assert_eq!(list[p].reference.number, inside[0]);

        let reached = reach(document, list[p].reference.number);
        let outside: HashSet<u32> = reached
            .difference(&inside.iter().copied().collect())
            .copied()
            .collect();
        let listed: HashSet<u32> = ids[p].iter().map(|&id| group_object[id]).collect();
        assert!(listed.is_subset(&outside), "page {p}");
        for n in outside.difference(&listed) {
            assert!(
                (offset_of[n] as i64) < lin["H0"] || offset_of[n] as i64 >= cursor,
                "page {p}: object {n} is unlisted but in the page sections"
            );
        }
        if p == 0 {
            assert!(ids[p].is_empty());
        }

        let contents: Vec<u32> = content_numbers(document, list[p].reference.number)
            .into_iter()
            .filter(|n| inside.contains(n))
            .collect();
        if let (Some(first), Some(last)) = (contents.first(), contents.last()) {
            assert_eq!(offset_of[first] as i64 - page_start[p], offsets[p]);
            assert_eq!(
                offset_of[last] as i64 + length_of(*last) - offset_of[first] as i64,
                spans[p]
            );
        } else {
            assert_eq!((offsets[p], spans[p]), (0, 0));
        }
    }
}

fn content_numbers(document: &mut Document, page: u32) -> Vec<u32> {
    let mut numbers = Vec::new();
    let dict = document.get(page).unwrap().as_dict().unwrap().clone();
    let mut contents = dict.get("Contents").cloned();
    if let Some(Object::Ref(r)) = &contents {
        numbers.push(r.number);
        contents = document.get(r.number).map(|o| (*o).clone());
    }
    if let Some(Object::Array(items)) = contents {
        for item in items {
            if let Object::Ref(r) = item {
                numbers.push(r.number);
            }
        }
    }
    numbers
}

/// The objects a page uses: all it reaches except the other pages and its own /Parent.
pub fn reach(document: &mut Document, page: u32) -> HashSet<u32> {
    let pages: HashSet<u32> = document
        .pages()
        .iter()
        .map(|p| p.reference.number)
        .collect();
    let mut seen = HashSet::from([page]);
    let mut todo: Vec<Object> = Vec::new();
    fn push(
        value: &Object,
        top: bool,
        document: &mut Document,
        pages: &HashSet<u32>,
        seen: &mut HashSet<u32>,
        todo: &mut Vec<Object>,
    ) {
        match value {
            Object::Ref(r) if !pages.contains(&r.number) && seen.insert(r.number) => {
                if let Some(target) = document.get(r.number) {
                    todo.push((*target).clone());
                }
            }
            Object::Array(items) => {
                for i in items {
                    push(i, false, document, pages, seen, todo);
                }
            }
            Object::Stream(s) => push(
                &Object::Dict(s.dict.clone()),
                false,
                document,
                pages,
                seen,
                todo,
            ),
            Object::Dict(d) => {
                for (key, v) in d.entries() {
                    if !(top && key.is("Parent")) {
                        push(v, false, document, pages, seen, todo);
                    }
                }
            }
            _ => {}
        }
    }
    let start = (*document.get(page).unwrap()).clone();
    push(&start, true, document, &pages, &mut seen, &mut todo);
    while let Some(next) = todo.pop() {
        push(&next, false, document, &pages, &mut seen, &mut todo);
    }
    seen.remove(&page);
    seen
}
