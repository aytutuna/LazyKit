using System.Globalization;
using System.Text;
using LazyScan.Core;
using LazyScan.Core.Tests;

var inv = CultureInfo.InvariantCulture;
string F(double v) => v.ToString("R", inv);
string Fnv(byte[] b) { ulong h = 14695981039346656037UL; foreach (var x in b) { h ^= x; h *= 1099511628211UL; } return h.ToString("x16"); }
string C(GutterCandidate? c) => c is null ? "null" : $"[\"{c.Axis}\",{F(c.Center)},{F(c.Confidence)},\"{c.Kind}\"]";
string G(GutterResult? g) => g is null ? "null" : $"[\"{g.Axis}\",{g.Position},{F(g.Confidence)},\"{g.Kind}\"]";

var c3 = new TestPages.Canvas(1100, 850, 245, 0xB00C0001);
var sp = TestPages.ShadowSpread();
Array.Copy(sp.Pixels, c3.P, sp.Pixels.Length);
c3.FillRect(571, 0, 2, 850, 60);

var pages = new List<(string, GrayImage)>
{
    ("shadow", TestPages.ShadowSpread()), ("margin", TestPages.MarginSpread()), ("blank-facing", TestPages.BlankFacingSpread()),
    ("single", TestPages.SinglePageAcross()), ("two-column", TestPages.TwoColumnPage()), ("section-gap", TestPages.SectionGapPage()),
    ("beside-empty", TestPages.PageBesideEmptyGlass()), ("folded", TestPages.FoldedLetter()), ("title0", TestPages.TitleFacingText(0)),
    ("title250", TestPages.TitleFacingText(250)), ("clean-blank", TestPages.CleanBlank()), ("text", TestPages.TextPage()),
    ("blank-facing-noshadow", TestPages.Spread(550, 40, 80, 0, 0, 0xB00C0003, blankLeft: true)),
    ("blank-both", TestPages.Spread(550, 30, 80, 250, 17, 0xB00C000E, blankLeft: true, blankRight: true)),
    ("dark-line", c3.Gray()),
    ("q-shadow", TestPages.QuarterTurned(TestPages.ShadowSpread())), ("q-margin", TestPages.QuarterTurned(TestPages.MarginSpread())),
    ("q-single", TestPages.QuarterTurned(TestPages.SinglePageAcross())), ("q-folded", TestPages.QuarterTurned(TestPages.FoldedLetter())),
};
var sb = new StringBuilder("{\n  \"about\": \"Lazy Scan's synthetic spreads through its C# BookSplitter (LazyScan b31c82fd). Made by tools/scan-vectors/book; splits are FNV-1a sums of the pages' RGBA bytes.\",\n  \"gray\": {\n");
for (int i = 0; i < pages.Count; i++)
{
    var (name, g) = pages[i];
    var cands = BookSplitter.Candidates(g);
    sb.Append($"    \"{name}\": {{\"find\":{C(BookSplitter.FindGutter(g))},\"candidates\":[{string.Join(",", cands.Select(C))}]");
    foreach (var axis in new[] { GutterAxis.Vertical, GutterAxis.Horizontal })
    {
        var p = BookSplitter.Profile(g, axis);
        string tag = axis == GutterAxis.Vertical ? "v" : "h";
        sb.Append($",\"{tag}\":{{\"len\":{p.Length},\"bsum\":{F(p.Brightness.Sum())},\"isum\":{F(p.Ink.Sum())},\"shadow\":{C(BookSplitter.FindShadow(p, g.Dpi))},\"margin\":{C(BookSplitter.FindMargin(p, g.Dpi))}}}");
    }
    sb.Append(i + 1 < pages.Count ? "},\n" : "}\n");
}
sb.Append("  },\n  \"rgba\": {\n");
var big = TestPages.Enlarged(TestPages.ShadowSpread(), 3);
var book = TestPages.ShadowSpread().ToRgba();
var single = TestPages.SinglePageAcross().ToRgba();
sb.Append($"    \"big\": {G(BookSplitter.FindGutter(big, 300))},\n");
sb.Append($"    \"book\": {G(BookSplitter.FindGutter(book, 100))},\n");
sb.Append($"    \"single\": {G(BookSplitter.FindGutter(single, 100))},\n");
sb.Append($"    \"cut_auto\": {G(BookSplitter.Cut(book, 100, new BookSplitOptions()))},\n");
sb.Append($"    \"cut_single\": {G(BookSplitter.Cut(single, 100, new BookSplitOptions()))},\n");
sb.Append($"    \"cut_last\": {G(BookSplitter.Cut(book, 100, new BookSplitOptions(CutAt: BookCutAt.SameAsLast, LastCut: 0.3)))},\n");
var items = new List<string>();
var gut = BookSplitter.FindGutter(book, 100)!;
foreach (int turns in new[] { 0, 1, 2, 3 })
    foreach (bool rtl in new[] { false, true })
    {
        var parts = BookSplitter.Split(book, gut, turns, rtl);
        items.Add($"    \"split_{turns}_{(rtl ? 1 : 0)}\": [{string.Join(",", parts.Select(p => $"[{p.Width},{p.Height},\"{Fnv(p.Pixels)}\"]"))}]");
    }
var hg = new GutterResult(GutterAxis.Horizontal, 400, 0.2, GutterKind.Margin);
foreach (int turns in new[] { 0, 1, 3 })
{
    var parts = BookSplitter.Split(book, hg, turns, false);
    items.Add($"    \"hsplit_{turns}\": [{string.Join(",", parts.Select(p => $"[{p.Width},{p.Height},\"{Fnv(p.Pixels)}\"]"))}]");
}
sb.Append(string.Join(",\n", items)).Append("\n  }\n}\n");
Console.Write(sb.ToString());
