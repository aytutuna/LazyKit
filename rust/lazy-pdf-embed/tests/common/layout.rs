// Fonts with layout tables made to order, for shaping hostile ones: the scripts and features that route text into the
// lookups are fixed, and the lookup lists are whatever the caller (a test, or the fuzz target) puts in.

fn push(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

// Both lists are in tag order, as a font's are, since they are searched by bisection.
const SCRIPTS: &[&[u8; 4]] = &[
    b"DFLT", b"arab", b"beng", b"bng2", b"dev2", b"deva", b"hebr", b"latn", b"thai",
];
const FEATURES: &[&[u8; 4]] = &[
    b"abvs", b"akhn", b"blws", b"calt", b"ccmp", b"fina", b"half", b"init", b"isol", b"kern",
    b"liga", b"locl", b"mark", b"medi", b"mkmk", b"rlig",
];

// A GSUB or GPOS table: every script's default language system uses every feature, and every feature runs the first
// lookups of the list that follows.
fn layout_table(lookup_list: &[u8], scripts_in: &[&[u8; 4]], features_in: &[&[u8; 4]]) -> Vec<u8> {
    let mut scripts = Vec::new();
    push(&mut scripts, scripts_in.len() as u16);
    let script_table_len = 4 + 6 + 2 * features_in.len();
    for (i, tag) in scripts_in.iter().enumerate() {
        scripts.extend_from_slice(*tag);
        push(
            &mut scripts,
            (2 + 6 * scripts_in.len() + i * script_table_len) as u16,
        );
    }
    for _ in scripts_in.iter() {
        push(&mut scripts, 4); // the default language system, after this header
        push(&mut scripts, 0);
        push(&mut scripts, 0); // lookup order
        push(&mut scripts, 0xFFFF); // no required feature
        push(&mut scripts, features_in.len() as u16);
        for f in 0..features_in.len() {
            push(&mut scripts, f as u16);
        }
    }

    let lookups = u16::from_be_bytes([lookup_list[0], lookup_list[1]]).min(8);
    let feature_len = 4 + 2 * usize::from(lookups);
    let mut features = Vec::new();
    push(&mut features, features_in.len() as u16);
    for (i, tag) in features_in.iter().enumerate() {
        features.extend_from_slice(*tag);
        push(
            &mut features,
            (2 + 6 * features_in.len() + i * feature_len) as u16,
        );
    }
    for _ in features_in.iter() {
        push(&mut features, 0);
        push(&mut features, lookups);
        for l in 0..lookups {
            push(&mut features, l);
        }
    }

    let mut table = Vec::new();
    push32(&mut table, 0x0001_0000);
    push(&mut table, 10);
    push(&mut table, (10 + scripts.len()) as u16);
    push(&mut table, (10 + scripts.len() + features.len()) as u16);
    table.extend(scripts);
    table.extend(features);
    table.extend_from_slice(lookup_list);
    table
}

/// `font` with its layout tables replaced by a GSUB and a GPOS that carry these lookup lists (each a whole LookupList
/// table, starting with its count). The font's own tables are kept.
pub fn with_layout(font: &[u8], gsub_lookups: &[u8], gpos_lookups: &[u8]) -> Vec<u8> {
    with_tables(font, gsub_lookups, gpos_lookups, SCRIPTS, FEATURES)
}

/// Like `with_layout`, with these script and feature tags (each list in tag order) in place of the usual ones.
pub fn with_tables(
    font: &[u8],
    gsub_lookups: &[u8],
    gpos_lookups: &[u8],
    scripts: &[&[u8; 4]],
    features: &[&[u8; 4]],
) -> Vec<u8> {
    let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for i in 0..count {
        let record = &font[12 + 16 * i..28 + 16 * i];
        let tag: [u8; 4] = record[..4].try_into().unwrap();
        let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(record[12..16].try_into().unwrap()) as usize;
        if tag != *b"GSUB" && tag != *b"GPOS" {
            tables.push((tag, font[offset..offset + length].to_vec()));
        }
    }
    tables.push((*b"GSUB", layout_table(gsub_lookups, scripts, features)));
    tables.push((*b"GPOS", layout_table(gpos_lookups, scripts, features)));
    tables.sort_by_key(|t| t.0);

    let mut out = Vec::new();
    out.extend_from_slice(&font[..4]);
    push(&mut out, tables.len() as u16);
    out.extend_from_slice(&[0; 6]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        push32(&mut out, 0);
        push32(&mut out, offset as u32);
        push32(&mut out, data.len() as u32);
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn coverage_of_every_glyph() -> Vec<u8> {
    let mut out = Vec::new();
    for value in [2, 1, 0, 0xFFFF, 0] {
        push(&mut out, value);
    }
    out
}

// A context lookup (type 5 in GSUB, 7 in GPOS), format 3, whose records call these lookups on the first glyph.
fn context_lookup(kind: u16, calls: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    push(&mut out, kind);
    push(&mut out, 0);
    push(&mut out, 1);
    push(&mut out, 8); // the subtable, after this header
    push(&mut out, 3);
    push(&mut out, 1);
    push(&mut out, calls.len() as u16);
    push(&mut out, (8 + 4 * calls.len()) as u16);
    for &call in calls {
        push(&mut out, 0);
        push(&mut out, call);
    }
    out.extend(coverage_of_every_glyph());
    out
}

fn lookup_list(lookups: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    push(&mut out, lookups.len() as u16);
    let mut offset = 2 + 2 * lookups.len();
    for lookup in lookups {
        push(&mut out, offset as u16);
        offset += lookup.len();
    }
    for lookup in lookups {
        out.extend_from_slice(lookup);
    }
    out
}

/// A lookup that calls itself twice for the first glyph it matches, which a shaper without limits would follow for ever.
pub fn self_calling(kind: u16) -> Vec<u8> {
    lookup_list(&[context_lookup(kind, &[0, 0])])
}

/// Two lookups that call each other twice each.
pub fn calling_each_other(kind: u16) -> Vec<u8> {
    lookup_list(&[context_lookup(kind, &[1, 1]), context_lookup(kind, &[0, 0])])
}

/// A list of `count` lookups that all share one table, a context lookup that calls the next one in the list.
pub fn many_lookups(kind: u16, count: u16) -> Vec<u8> {
    let one = context_lookup(kind, &[count - 1]);
    let mut out = Vec::new();
    push(&mut out, count);
    let shared = 2 + 2 * usize::from(count);
    for _ in 0..count {
        push(&mut out, shared as u16);
    }
    out.extend(one);
    out
}
