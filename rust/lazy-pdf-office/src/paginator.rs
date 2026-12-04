//! Sets a document on pages. Sections and page breaks start pages; a paragraph breaks across pages with widow and
//! orphan control; keep-with-next moves a chain of paragraphs together; space before is dropped at the top of a page
//! that a full page ended. Header and footer bands are laid out last, when the page count is known.

use std::collections::HashSet;
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::fonts::LayoutFonts;
use crate::model::{
    Block, COMPLEX_SCRIPT, Document, Field, Geometry, Layout, Page, PageVariant, Paragraph,
    PlacedBox, PlacedImage, PlacedRect, PlacedText, Section, Skipped,
};
use crate::paragraph::{self, Atom, Line, ParagraphLines};
use crate::table::{self, CellLines, RowLines, TableLines};

pub const MAX_PAGES: usize = 10_000;
const TOLERANCE: f64 = 0.01;
const MIN_AREA: f64 = 36.0;

struct PageState<'a> {
    section: &'a Section,
    variant: PageVariant,
    top: f64,
    bottom: f64,
    hard: bool,
    y: f64,
    has_content: bool,
    boxes: Vec<PlacedBox>,
}

enum Laid<'a> {
    Paragraph(ParagraphLines<'a>),
    Table(TableLines<'a>),
    Break,
}

pub struct Paginator<'a> {
    document: &'a Document,
    fonts: &'a LayoutFonts<'a>,
    pages: Vec<PageState<'a>>,
    complex: usize,
    // The body area of each kind of page of the section being laid out, and how many pages it has so far.
    areas: [(f64, f64); 3],
    section_pages: usize,
}

// What a placed box costs once its page is done, with the strings it holds; the pages stay until the end.
pub(crate) const BOX_BYTES: u64 = 192;

pub fn paginate(document: &Document, fonts: &LayoutFonts) -> Result<Layout> {
    Paginator {
        document,
        fonts,
        pages: Vec::new(),
        complex: 0,
        areas: [(0.0, 0.0); 3],
        section_pages: 0,
    }
    .run()
}

impl<'a> Paginator<'a> {
    fn run(mut self) -> Result<Layout> {
        if self.document.sections.is_empty() {
            return Err(Error::unsupported("The document has no section."));
        }
        let document = self.document;
        for section in &document.sections {
            self.section(section)?;
        }

        let total = self.pages.len();
        let mut pages = Vec::with_capacity(total);
        let states = std::mem::take(&mut self.pages);
        for (i, page) in states.into_iter().enumerate() {
            let geometry = page.section.page;
            let mut boxes = Vec::new();
            let number = (i + 1).to_string();
            let count = total.to_string();
            let field = |kind: Field| {
                if kind == Field::PageNumber {
                    number.clone()
                } else {
                    count.clone()
                }
            };
            let (header, _) = self.band(
                page.section.header_of(page.variant),
                &geometry,
                Some(&field),
                false,
            )?;
            let (footer, footer_height) = self.band(
                page.section.footer_of(page.variant),
                &geometry,
                Some(&field),
                false,
            )?;
            emit_band(&mut boxes, &header, &geometry, geometry.header_distance);
            emit_band(
                &mut boxes,
                &footer,
                &geometry,
                geometry.height - geometry.footer_distance - footer_height,
            );
            let last = if i + 1 == total { page.boxes.len() } else { 0 };
            self.fonts.hold(BOX_BYTES * (boxes.len() + last) as u64)?;
            boxes.extend(page.boxes);
            pages.push(Page {
                width: geometry.width,
                height: geometry.height,
                boxes,
            });
        }
        Ok(Layout {
            pages,
            skipped: self.skipped(),
            missing: self.fonts.missing.borrow().iter().copied().collect(),
        })
    }

    fn skipped(&self) -> Vec<Skipped> {
        let mut all: Vec<Skipped> = Vec::new();
        let mut add = |kind: &str, count: usize| {
            if count == 0 {
                return;
            }
            match all.iter_mut().find(|s| s.kind == kind) {
                Some(s) => s.count += count,
                None => all.push(Skipped {
                    kind: kind.to_string(),
                    count,
                }),
            }
        };
        for s in &self.document.skipped {
            add(&s.kind, s.count);
        }
        add(COMPLEX_SCRIPT, self.complex);
        all
    }

    fn band<'p>(
        &mut self,
        source: &'p [Paragraph],
        geometry: &Geometry,
        field: Option<&dyn Fn(Field) -> String>,
        count: bool,
    ) -> Result<(Vec<ParagraphLines<'p>>, f64)> {
        let width = geometry.width - geometry.left - geometry.right;
        let mut height = 0.0;
        let mut paragraphs = Vec::new();
        for paragraph in source {
            let lines = paragraph::run(
                paragraph,
                self.fonts,
                width,
                geometry.height - geometry.top - geometry.bottom,
                field,
            )?;
            if count && lines.complex_script {
                self.complex += 1;
            }
            height += paragraph.before + lines.height() + paragraph.after;
            paragraphs.push(lines);
        }
        Ok((paragraphs, height))
    }

    fn section(&mut self, section: &'a Section) -> Result<()> {
        let g = section.page;
        let sized = |v: f64| (72.0..=14400.0).contains(&v);
        if !sized(g.width)
            || !sized(g.height)
            || g.top.is_nan()
            || g.bottom.is_nan()
            || g.left.is_nan()
            || g.right.is_nan()
            || g.top < 0.0
            || g.bottom < 0.0
            || g.left < 0.0
            || g.right < 0.0
            || g.width - g.left - g.right < MIN_AREA
            || g.height - g.top - g.bottom < MIN_AREA
        {
            return Err(Error::unsupported(
                "The page size or margins leave no room for text.",
            ));
        }
        let width = g.width - g.left - g.right;
        // A band shared by several kinds of page is counted once.
        let mut counted: HashSet<*const Vec<Paragraph>> = HashSet::new();
        let one = |_: Field| "1".to_string();
        for (v, variant) in [PageVariant::Default, PageVariant::First, PageVariant::Even]
            .into_iter()
            .enumerate()
        {
            let used = variant == PageVariant::Default
                || if variant == PageVariant::First {
                    section.title_page
                } else {
                    section.even_and_odd
                };
            let header = section.header_of(variant);
            let footer = section.footer_of(variant);
            let count_header = used && counted.insert(Arc::as_ptr(header));
            let (_, header_height) = self.band(header, &g, Some(&one), count_header)?;
            let count_footer = used && counted.insert(Arc::as_ptr(footer));
            let (_, footer_height) = self.band(footer, &g, Some(&one), count_footer)?;
            let mut top = if header_height > 0.0 {
                g.top.max(g.header_distance + header_height)
            } else {
                g.top
            };
            let mut bottom = if footer_height > 0.0 {
                (g.height - g.bottom).min(g.height - g.footer_distance - footer_height)
            } else {
                g.height - g.bottom
            };
            // A band that would leave no body gives way to the margins.
            if bottom - top < MIN_AREA {
                (top, bottom) = (g.top, g.height - g.bottom);
            }
            self.areas[v] = (top, bottom);
        }
        self.section_pages = 0;

        let body = self.areas[0].1 - self.areas[0].0;
        let mut blocks: Vec<Laid<'a>> = Vec::new();
        for block in &section.blocks {
            match block {
                Block::Paragraph(paragraph) => {
                    let lines = paragraph::run(paragraph, self.fonts, width, body, None)?;
                    if lines.complex_script {
                        self.complex += 1;
                    }
                    blocks.push(Laid::Paragraph(lines));
                }
                Block::Table(t) => blocks.push(Laid::Table(table::measure(
                    t,
                    self.fonts,
                    width,
                    body,
                    &mut self.complex,
                )?)),
                Block::PageBreak => blocks.push(Laid::Break),
            }
        }

        self.new_page(section, true)?;
        for i in 0..blocks.len() {
            match &blocks[i] {
                Laid::Paragraph(lines) => self.place(&blocks, i, lines, section)?,
                Laid::Table(table) => self.place_table(table, section)?,
                Laid::Break => self.new_page(section, true)?,
            }
        }
        Ok(())
    }

    fn new_page(&mut self, section: &'a Section, hard: bool) -> Result<()> {
        if self.pages.len() >= MAX_PAGES {
            return Err(Error::unsupported("The document has too many pages."));
        }
        // The first page of a section and the even pages count by the page's place in the document.
        let variant = if section.title_page && self.section_pages == 0 {
            PageVariant::First
        } else if section.even_and_odd && (self.pages.len() + 1).is_multiple_of(2) {
            PageVariant::Even
        } else {
            PageVariant::Default
        };
        if let Some(done) = self.pages.last() {
            self.fonts.hold(BOX_BYTES * done.boxes.len() as u64)?;
        }
        self.section_pages += 1;
        let (top, bottom) = self.areas[variant as usize];
        self.pages.push(PageState {
            section,
            variant,
            top,
            bottom,
            hard,
            y: top,
            has_content: false,
            boxes: Vec::new(),
        });
        Ok(())
    }

    fn place(
        &mut self,
        blocks: &[Laid<'a>],
        index: usize,
        lines: &ParagraphLines<'a>,
        section: &'a Section,
    ) -> Result<()> {
        let paragraph = lines.source;
        if paragraph.page_break_before && self.pages.last().is_some_and(|p| p.has_content) {
            self.new_page(section, true)?;
        }
        if paragraph.keep_with_next {
            self.keep_together(blocks, index, section)?;
        }

        let mut placed = 0;
        let count = lines.lines.len();
        while placed < count {
            let page = self.pages.last().unwrap();
            let before = if placed == 0 && (page.has_content || page.hard) {
                paragraph.before
            } else {
                0.0
            };
            let room = page.bottom - page.y - before + TOLERANCE;
            let mut fit = 0;
            let mut used = 0.0;
            while placed + fit < count && used + lines.lines[placed + fit].height <= room {
                used += lines.lines[placed + fit].height;
                fit += 1;
            }

            let mut take = fit;
            if placed + fit < count {
                if paragraph.widow_control {
                    if count - placed - take == 1 && take > 1 {
                        take -= 1;
                    }
                    if placed == 0 && take == 1 && page.has_content {
                        take = 0;
                    }
                }
                if take == 0 && !page.has_content {
                    take = 1;
                }
                if take == 0 {
                    self.new_page(section, false)?;
                    continue;
                }
            } else {
                take = count - placed;
            }

            let origin = section.page.left;
            let page = self.pages.last_mut().unwrap();
            page.y += before;
            for k in placed..placed + take {
                emit_line(&mut page.boxes, &lines.lines[k], origin, page.y);
                page.y += lines.lines[k].height;
            }
            page.has_content = true;
            placed += take;
            if placed < count {
                self.new_page(section, false)?;
            }
        }
        self.pages.last_mut().unwrap().y += paragraph.after;
        Ok(())
    }

    // A chain of keep-with-next paragraphs and the first lines of the one after it move to a fresh page when they
    // would not fit in what is left of this one, if they fit on a page of their own.
    fn keep_together(
        &mut self,
        blocks: &[Laid<'a>],
        index: usize,
        section: &'a Section,
    ) -> Result<()> {
        let page = self.pages.last().unwrap();
        if !page.has_content {
            return Ok(());
        }
        let mut need = 0.0;
        let mut k = index;
        while let Some(Laid::Paragraph(member)) = blocks.get(k) {
            if !member.source.keep_with_next {
                break;
            }
            need += member.source.before + member.height() + member.source.after;
            k += 1;
        }
        match blocks.get(k) {
            Some(Laid::Paragraph(next)) => {
                let lead = next
                    .lines
                    .len()
                    .min(if next.source.widow_control { 2 } else { 1 });
                need += next.source.before;
                for line in &next.lines[..lead] {
                    need += line.height;
                }
            }
            Some(Laid::Table(table)) if !table.rows.is_empty() => need += table.rows[0].height,
            _ => {}
        }
        if need > page.bottom - page.y + TOLERANCE && need <= page.bottom - page.top {
            self.new_page(section, false)?;
        }
        Ok(())
    }
}

fn emit_band(
    boxes: &mut Vec<PlacedBox>,
    paragraphs: &[ParagraphLines],
    geometry: &Geometry,
    top: f64,
) {
    let mut y = top;
    for paragraph in paragraphs {
        y += paragraph.source.before;
        for line in &paragraph.lines {
            emit_line(boxes, line, geometry.left, y);
            y += line.height;
        }
        y += paragraph.source.after;
    }
}

fn same_style(a: &Atom, b: &Atom) -> bool {
    !b.is_tab()
        && !b.is_newline()
        && !b.is_zero_width()
        && b.picture().is_none()
        && std::rc::Rc::ptr_eq(&a.face, &b.face)
        && a.level == b.level
        && a.size == b.size
        && a.run.color == b.run.color
        && a.run.underline == b.run.underline
        && a.run.strike == b.run.strike
        && a.run.highlight == b.run.highlight
        && a.run.shift == b.run.shift
}

// Highlights go under the text and underlines and strikes over it. A piece is a stretch of one style; tabs, line
// breaks and the spaces that end the line draw nothing and split the pieces.
pub(crate) fn emit_line(boxes: &mut Vec<PlacedBox>, line: &Line, origin_x: f64, top: f64) {
    let Some(ink) = line.atoms.iter().rposition(|a| !a.is_blank() || a.is_tab()) else {
        return;
    };
    let mut highlights: Vec<PlacedBox> = Vec::new();
    let mut texts: Vec<PlacedBox> = Vec::new();
    let mut over: Vec<PlacedBox> = Vec::new();
    let mut pictures: Vec<PlacedBox> = Vec::new();
    let baseline = top + line.baseline;
    let mut from = 0;
    while from <= ink {
        let first = &line.atoms[from];
        if let Some(picture) = first.picture() {
            let mut picture = picture.clone();
            let mut y = baseline - first.picture_height - first.run.shift;
            let mut height = first.picture_height;
            // Under exact spacing the picture can reach above the line; Word cuts it off at the line top.
            if y < top {
                let cut = top - y;
                height -= cut;
                let visible = 1.0 - picture.crop_top - picture.crop_bottom;
                picture.crop_top += visible * cut / first.picture_height;
                y = top;
            }
            if height > 0.01 {
                pictures.push(PlacedBox::Image(PlacedImage {
                    x: origin_x + first.x,
                    y,
                    width: first.width,
                    height,
                    source: picture,
                    rotation: 0.0,
                    flip_h: false,
                }));
            }
            from += 1;
            continue;
        }
        if first.is_tab() || first.is_newline() || first.is_zero_width() {
            from += 1;
            continue;
        }
        let mut to = from;
        let odd = first.is_right_to_left();
        // Justification gaps sit inside a left-to-right piece as TJ adjustments; a right-to-left piece is cut after
        // each gap.
        while to < ink
            && same_style(first, &line.atoms[to + 1])
            && !(odd && line.atoms[to].extra > 0.0)
        {
            to += 1;
        }
        let mut text = String::new();
        let mut extra = 0.0;
        let (mut x, mut box_left, mut box_right) = (f64::MAX, f64::MAX, f64::MIN);
        for atom in &line.atoms[from..=to] {
            text.push(char::from_u32(atom.code as u32).unwrap_or('\u{FFFD}'));
            if atom.extra > 0.0 && !odd {
                extra = atom.extra;
            }
            x = x.min(atom.x);
            box_left = box_left.min(atom.box_left());
            box_right = box_right.max(atom.box_right());
        }
        let run = &first.run;
        let width = box_right - box_left;
        x += origin_x;
        box_left += origin_x;
        let (shift, size) = (run.shift, first.size);
        let bar = size * 0.05;
        if let Some(highlight) = run.highlight {
            highlights.push(PlacedBox::Rect(PlacedRect {
                x: box_left,
                y: baseline - shift - first.run_face.ascent * size,
                width,
                height: (first.run_face.ascent + first.run_face.descent) * size,
                color: highlight,
            }));
        }
        texts.push(PlacedBox::Text(PlacedText {
            x,
            baseline: baseline - shift,
            text,
            family: first.face.family.clone(),
            bold: first.face.style.bold(),
            italic: first.face.style.italic(),
            size,
            color: run.color,
            space_extra: extra,
            rtl: odd,
        }));
        if run.underline {
            over.push(PlacedBox::Rect(PlacedRect {
                x: box_left,
                y: baseline - shift + size * 0.1,
                width,
                height: bar,
                color: run.color,
            }));
        }
        if run.strike {
            over.push(PlacedBox::Rect(PlacedRect {
                x: box_left,
                y: baseline - shift - size * 0.3,
                width,
                height: bar,
                color: run.color,
            }));
        }
        from = to + 1;
    }
    // Every highlight precedes every text of the line.
    boxes.extend(highlights);
    boxes.extend(pictures);
    boxes.extend(texts);
    boxes.extend(over);
}

//
// Rows go on one group at a time (a group is rows joined by a vertical merge). A group that does not fit moves to a
// fresh page; a single row whose lines do not fit is cut between lines. Header rows come back at the top of every
// page the table continues on.

struct RowProgress {
    /// Lines of each cell already placed.
    taken: Vec<usize>,
    /// Height of the pieces already placed.
    used: f64,
}

impl<'a> Paginator<'a> {
    fn place_table(&mut self, table: &TableLines<'a>, section: &'a Section) -> Result<()> {
        // Only a page with something on it gains by starting a fresh one.
        let mut movable = self.pages.last().unwrap().has_content;
        let body = {
            let p = self.pages.last().unwrap();
            p.bottom - p.top
        };
        let mut progress: Option<RowProgress> = None;
        let mut i = 0;
        while i < table.rows.len() {
            let page = self.pages.last().unwrap();
            let room = page.bottom - page.y + TOLERANCE;
            let next = table.next[i];
            let row = &table.rows[i];
            if progress.is_none() {
                let height = table.height(i, next);
                let mut whole = height <= room;
                if !whole {
                    let cut = next == i + 1
                        && row.has_lines()
                        && row.need > room
                        && (!row.source.cant_split || !movable || height > body);
                    if cut {
                        progress = Some(RowProgress {
                            taken: vec![0; row.cells.len()],
                            used: 0.0,
                        });
                    } else if movable {
                        self.advance_table(table, section, i)?;
                        movable = false;
                        continue;
                    } else {
                        whole = true;
                    }
                }
                if whole {
                    let origin = section.page.left;
                    let page = self.pages.last_mut().unwrap();
                    place_rows(page, table, i, next, origin);
                    page.y += height;
                    page.has_content = true;
                    movable = true;
                    i = next;
                    continue;
                }
            }

            let state = progress.as_mut().unwrap();
            let mut take = vec![0usize; row.cells.len()];
            let mut any = false;
            for c in 0..take.len() {
                let cell = &row.cells[c];
                let taken = state.taken[c];
                let mut used = if taken == 0 {
                    cell.source.margin_top
                } else {
                    0.0
                };
                let mut k = 0;
                while taken + k < cell.slots.len() && used + cell.slots[taken + k].height <= room {
                    used += cell.slots[taken + k].height;
                    k += 1;
                }
                if taken + k == cell.slots.len() && k > 0 && used + cell.source.margin_bottom > room
                {
                    k -= 1;
                }
                take[c] = k;
                any |= k > 0;
            }
            if !any {
                if movable {
                    self.advance_table(table, section, i)?;
                    movable = false;
                    continue;
                }
                // Nothing fits even here, so each cell gives one line to keep the table moving.
                for c in 0..take.len() {
                    take[c] = usize::from(state.taken[c] < row.cells[c].slots.len());
                }
            }

            let mut done = true;
            let mut piece = 0.0f64;
            for c in 0..take.len() {
                let cell = &row.cells[c];
                let taken = state.taken[c];
                let finished = taken + take[c] == cell.slots.len();
                done &= finished;
                let mut used = (if taken == 0 {
                    cell.source.margin_top
                } else {
                    0.0
                }) + (if finished {
                    cell.source.margin_bottom
                } else {
                    0.0
                });
                for k in 0..take[c] {
                    used += cell.slots[taken + k].height;
                }
                piece = piece.max(used);
            }
            if done {
                piece = piece.max((row.height - state.used).min(room - TOLERANCE));
            }
            let origin = section.page.left;
            let page = self.pages.last_mut().unwrap();
            emit_row_piece(
                page,
                row,
                origin,
                page.y,
                piece,
                &state.taken,
                &take,
                state.used == 0.0,
                done,
            );
            page.y += piece;
            page.has_content = true;
            state.used += piece;
            for c in 0..take.len() {
                state.taken[c] += take[c];
            }
            if done {
                progress = None;
                movable = true;
                i = next;
            } else {
                self.advance_table(table, section, i)?;
                movable = false;
            }
        }
        Ok(())
    }

    fn advance_table(
        &mut self,
        table: &TableLines<'a>,
        section: &'a Section,
        row: usize,
    ) -> Result<()> {
        self.new_page(section, false)?;
        if table.header == 0 || row < table.header {
            return Ok(());
        }
        let repeated: usize = table.rows[..table.header]
            .iter()
            .flat_map(|r| &r.cells)
            .map(|c| c.slots.len() + 1)
            .sum();
        self.fonts.spend(repeated as u64)?;
        let origin = section.page.left;
        let page = self.pages.last_mut().unwrap();
        place_rows(page, table, 0, table.header, origin);
        page.y += table.height(0, table.header);
        page.has_content = true;
        Ok(())
    }
}

/// Puts a whole table on one page with its top left corner at x, y; it is not split.
pub(crate) fn emit_table(boxes: &mut Vec<PlacedBox>, table: &TableLines, x: f64, y: f64) {
    let mut parts = CellBoxes::default();
    let mut y = y;
    let count = table.rows.len();
    for r in 0..count {
        for cell in &table.rows[r].cells {
            let height = table.height(r, count.min(r + cell.row_span));
            emit_cell(
                &mut parts,
                cell,
                x,
                y,
                height,
                0,
                cell.slots.len(),
                true,
                true,
            );
        }
        y += table.rows[r].height;
    }
    parts.add_to(boxes);
}

fn place_rows(page: &mut PageState, table: &TableLines, from: usize, to: usize, origin_x: f64) {
    let mut parts = CellBoxes::default();
    let mut y = page.y;
    for r in from..to {
        for cell in &table.rows[r].cells {
            let height = table.height(r, to.min(r + cell.row_span));
            emit_cell(
                &mut parts,
                cell,
                origin_x,
                y,
                height,
                0,
                cell.slots.len(),
                true,
                true,
            );
        }
        y += table.rows[r].height;
    }
    parts.add_to(&mut page.boxes);
}

fn emit_row_piece(
    page: &mut PageState,
    row: &RowLines,
    origin_x: f64,
    y: f64,
    height: f64,
    from: &[usize],
    count: &[usize],
    first: bool,
    last: bool,
) {
    let mut parts = CellBoxes::default();
    for c in 0..row.cells.len() {
        emit_cell(
            &mut parts,
            &row.cells[c],
            origin_x,
            y,
            height,
            from[c],
            from[c] + count[c],
            first,
            last,
        );
    }
    parts.add_to(&mut page.boxes);
}

#[derive(Default)]
struct CellBoxes {
    fills: Vec<PlacedBox>,
    texts: Vec<PlacedBox>,
    edges: Vec<PlacedBox>,
    seen: HashSet<[u64; 5]>,
}

impl CellBoxes {
    fn edge(&mut self, rect: PlacedRect) {
        let key = [
            rect.x.to_bits(),
            rect.y.to_bits(),
            rect.width.to_bits(),
            rect.height.to_bits(),
            rect.color as u64,
        ];
        if self.seen.insert(key) {
            self.edges.push(PlacedBox::Rect(rect));
        }
    }

    // Fills go under the text and borders over it; a shared edge is drawn once.
    fn add_to(self, boxes: &mut Vec<PlacedBox>) {
        boxes.extend(self.fills);
        boxes.extend(self.texts);
        boxes.extend(self.edges);
    }
}

// A piece of a cell: its fill, its lines from slot `from` up to `to`, then the borders of the sides it shows. The top
// border belongs to the first piece of a row and the bottom one to the last.
fn emit_cell(
    boxes: &mut CellBoxes,
    cell: &CellLines,
    origin_x: f64,
    y: f64,
    height: f64,
    from: usize,
    to: usize,
    first: bool,
    last: bool,
) {
    let source = cell.source;
    let x0 = origin_x + cell.x;
    let x1 = x0 + cell.width;
    let y1 = y + height;
    if let Some(fill) = source.fill {
        boxes.fills.push(PlacedBox::Rect(PlacedRect {
            x: x0,
            y,
            width: cell.width,
            height,
            color: fill,
        }));
    }

    let mut cursor = y + if from == 0 { source.margin_top } else { 0.0 };
    let mut content = 0.0;
    for k in from..to {
        content += cell.slots[k].height;
    }
    if first && last && source.valign != crate::model::VAlign::Top {
        let free = height - source.margin_top - source.margin_bottom - content;
        if free > 0.0 {
            cursor += if source.valign == crate::model::VAlign::Center {
                free / 2.0
            } else {
                free
            };
        }
    }
    for k in from..to {
        emit_line(
            &mut boxes.texts,
            &cell.slots[k].line,
            x0 + source.margin_left,
            cursor + cell.slots[k].lead,
        );
        cursor += cell.slots[k].height;
    }

    let rect = |x: f64, y: f64, width: f64, height: f64, color: i32| PlacedRect {
        x,
        y,
        width,
        height,
        color,
    };
    if first && let Some(top) = source.top {
        boxes.edge(rect(
            x0 - top.width / 2.0,
            y - top.width / 2.0,
            cell.width + top.width,
            top.width,
            top.color,
        ));
    }
    if last && let Some(bottom) = source.bottom {
        boxes.edge(rect(
            x0 - bottom.width / 2.0,
            y1 - bottom.width / 2.0,
            cell.width + bottom.width,
            bottom.width,
            bottom.color,
        ));
    }
    if let Some(left) = source.left {
        boxes.edge(rect(
            x0 - left.width / 2.0,
            y - left.width / 2.0,
            left.width,
            height + left.width,
            left.color,
        ));
    }
    if let Some(right) = source.right {
        boxes.edge(rect(
            x1 - right.width / 2.0,
            y - right.width / 2.0,
            right.width,
            height + right.width,
            right.color,
        ));
    }
}
