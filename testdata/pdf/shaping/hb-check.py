#!/usr/bin/env python3
"""Shapes the single-run lines of complex-input.txt with HarfBuzz itself and writes what it gives, in the format of the
glyph rows of complex-output.txt, to hb-output.txt. The Rust test lines_match_harfbuzz compares them.
Needs: pip install uharfbuzz. Run from this directory: python hb-check.py"""
import uharfbuzz as hb

FONTS = "../fonts/noto/Noto%s-Regular.ttf"


def num(x):
    x = round(x, 3)
    return str(int(x)) if x == int(x) else str(x)


out = []
for row in open("complex-input.txt", encoding="utf8").read().split("\n"):
    if not row.startswith("line "):
        continue
    _, name, base, text = row.split(" ", 3)
    # A line with digits is several bidi runs, which HarfBuzz leaves to its caller; this file is for one run.
    if any(c.isdigit() for c in text):
        continue
    face = hb.Face(hb.Blob.from_file_path(FONTS % name))
    font = hb.Font(face)
    buf = hb.Buffer()
    buf.add_str(text)
    buf.cluster_level = hb.BufferClusterLevel.MONOTONE_CHARACTERS
    buf.flags = (
        hb.BufferFlags.BOT
        | hb.BufferFlags.EOT
        | hb.BufferFlags.REMOVE_DEFAULT_IGNORABLES
        | hb.BufferFlags.DO_NOT_INSERT_DOTTED_CIRCLE
    )
    buf.guess_segment_properties()
    if base == "0":
        buf.direction = "ltr"
    hb.shape(font, buf, {})
    units = [0]
    for c in text:
        units.append(units[-1] + (2 if ord(c) > 0xFFFF else 1))
    starts = sorted({units[i.cluster] for i in buf.glyph_infos})
    ends = {s: (starts[k + 1] if k + 1 < len(starts) else units[-1]) for k, s in enumerate(starts)}
    scale = 1000 / face.upem
    glyphs = []
    for info, pos in zip(buf.glyph_infos, buf.glyph_positions):
        s = units[info.cluster]
        glyphs.append(
            "%s:%s:%s:%s:%d-%d"
            % (
                font.glyph_to_string(info.codepoint),
                num(pos.x_advance * scale),
                num(pos.x_offset * scale),
                num(pos.y_offset * scale),
                s,
                ends[s],
            )
        )
    points = " ".join("%04X" % ord(c) for c in text)
    out.append("line %s %s %s\n  glyphs %s\n" % (name, base, points, " ".join(glyphs)))

open("hb-output.txt", "w", encoding="utf8", newline="\n").write("".join(out))
