using System.Globalization;
using System.Text;
using LazyScan.Core;

var inv = CultureInfo.InvariantCulture;
string F(double v) => v.ToString("R", inv);
string Fnv(byte[] b) { ulong h = 14695981039346656037UL; foreach (var x in b) { h ^= x; h *= 1099511628211UL; } return h.ToString("x16"); }
string Img(RgbaImage i) => $"[{i.Width},{i.Height},\"{Fnv(i.Pixels)}\"]";
string Reg(DetectedPhotoRegion r) => $"[{F(r.Center.X)},{F(r.Center.Y)},{F(r.Size.Width)},{F(r.Size.Height)},{F(r.AngleDegrees)}]";
string Sz(SizeD s) => $"[{F(s.Width)},{F(s.Height)}]";
string Rc(RectD? r) => r is { } x ? $"[{F(x.X)},{F(x.Y)},{F(x.Width)},{F(x.Height)}]" : "null";
string B(bool b) => b ? "true" : "false";
string Pick(IdCardPick p) => $"{{\"kind\":\"{p.Kind}\",\"region\":{Reg(p.Region)},\"manual\":{B(p.NeedsManualCrop)}}}";

DetectedPhotoRegion Region(double x, double y, double w, double h, int dpi = 300, double angle = 0) =>
    new(new PointD(x * dpi, y * dpi), new SizeD(w * dpi, h * dpi), angle);

var letter = PaperSizes.Inches(PaperSize.Letter)!.Value;
var a4 = PaperSizes.Inches(PaperSize.A4)!.Value;
var card = new SizeD(IdCardDetector.CardLongSideInches, IdCardDetector.CardShortSideInches);
var portrait = new SizeD(card.Height, card.Width);

var sb = new StringBuilder("{\n  \"about\": \"Lazy Scan's ID card detector, layout and composer on synthetic regions, sides and beds (LazyScan b31c82fd). Made by tools/scan-vectors/card; images are FNV-1a sums of RGBA bytes.\",\n");
sb.Append($"  \"papers\": {{\"letter\":{Sz(letter)},\"a4\":{Sz(a4)}}},\n");

// Regions: each as [center x, center y, width, height, angle] in pixels, with the dpi they are scored at.
var regions = new List<(DetectedPhotoRegion R, int Dpi)>
{
    (Region(2, 2, 3.370, 2.125), 300), (Region(2, 2, 2.125, 3.370), 300), (Region(2, 2, 2.6, 2.6), 300), (Region(2, 2, 6, 4), 300),
    (Region(2, 2, 3.4, 2.1), 300), (Region(2, 2, 3, 0), 300), (Region(2, 2, 3.36, 2.13, angle: 7), 300), (Region(5, 2, 4.92, 3.46), 300),
    (Region(2, 2, 2.5, 1.6), 300), (Region(2, 2, 6, 3), 300), (Region(2, 2, 6.01, 3), 300), (Region(2, 2, 2.49, 1.6), 300),
    (Region(1, 1, 3.37, 2.125, 100), 100), (Region(1, 1, 3.37, 2.125, 600), 600), (Region(1, 1, 3.37, 2.125, 600), 0), (Region(1, 1, 3.37, 2.125, 600), -5),
};
sb.Append("  \"score\": [\n" + string.Join(",\n", regions.Select(x =>
    $"    [{Reg(x.R)},{x.Dpi},{F(IdCardDetector.Score(x.R, x.Dpi))},{B(IdCardDetector.Qualifies(x.R, x.Dpi))},{F(IdCardDetector.LongSideInches(x.R, x.Dpi))}]")) + "\n  ],\n");

var size = new SizeD(2550, 3510);
var sq = Region(5, 5, 2.6, 2.6); var cd = Region(2, 2, 3.36, 2.13, angle: 7); var pp = Region(5, 2, 4.92, 3.46); var ph = Region(4, 8, 6, 4);
var twin = Region(6, 6, 3.36, 2.13, angle: 7); var small = Region(2, 2, 2.0, 1.6); var huge = Region(4, 5, 7, 9);
var flipped = IdCardDetector.FlippedInPlace(Region(2, 2, 3.37, 2.125, angle: 4));
var picks = new List<(DetectedPhotoRegion[] Regions, DetectedPhotoRegion? Fallback)>
{
    ([sq, ph, cd, pp], null), ([sq, pp], null), ([cd, twin], null), ([small, huge], null), ([], null), ([Region(6, 8, 1.6, 1.6)], flipped),
    ([Region(3, 3, 3.37, 2.125)], flipped), ([], flipped), ([huge, huge], null), ([small, Region(2, 2, 2.0, 1.6)], null),
};
sb.Append("  \"pick\": [\n" + string.Join(",\n", picks.Select(p =>
    $"    {{\"regions\":[{string.Join(",", p.Regions.Select(Reg))}],\"dpi\":300,\"size\":{Sz(size)},\"fallback\":{(p.Fallback is null ? "null" : Reg(p.Fallback))},\"pick\":{Pick(IdCardDetector.PickCard(p.Regions, 300, size, p.Fallback))}}}")) + "\n  ],\n");
sb.Append("  \"flip\": [\n" + string.Join(",\n", new[] { Region(2, 2, 3.37, 2.125, angle: 4), Region(2, 2, 3, 2), Region(2, 2, 3, 2, angle: -7.5) }.Select(r =>
    $"    [{Reg(r)},{Reg(IdCardDetector.FlippedInPlace(r))}]")) + "\n  ],\n");

string Area(IdCardScanArea a) => $"{{\"dpi\":{a.Dpi},\"size\":{Sz(a.PixelSize)},\"selection\":{Rc(a.Selection)}}}";
var front300 = new IdCardScanArea(300, new SizeD(2550, 3510), null);
var places = new List<(DetectedPhotoRegion R, IdCardScanArea Front, IdCardScanArea Back)>
{
    (Region(2, 2, 3.37, 2.125, angle: 4), front300, front300),
    (Region(2, 2, 3.37, 2.125, angle: 4), front300, new IdCardScanArea(150, new SizeD(1275, 1755), null)),
    (Region(2, 2, 3.37, 2.125, angle: 4), front300, new IdCardScanArea(150, new SizeD(1276, 1756), null)),
    (Region(2, 2, 3.37, 2.125, angle: 4), front300, new IdCardScanArea(150, new SizeD(1300, 1755), null)),
    (Region(2, 2, 3.37, 2.125, angle: 4), front300, new IdCardScanArea(300, new SizeD(2550, 3510), new RectD(0, 0, 0.5, 0.5))),
    (Region(2, 2, 3.37, 2.125, angle: 4), new IdCardScanArea(300, new SizeD(2550, 3510), new RectD(0, 0, 0.5, 0.5)), new IdCardScanArea(300, new SizeD(2550, 3510), new RectD(0, 0, 0.5, 0.5))),
    (Region(2, 2, 3.37, 2.125, angle: 4), new IdCardScanArea(0, new SizeD(2550, 3510), null), front300),
    (Region(2, 2, 3.37, 2.125, angle: 4), front300, new IdCardScanArea(0, new SizeD(2550, 3510), null)),
    (Region(2, 2, 3.37, 2.125), front300, new IdCardScanArea(600, new SizeD(5100, 7020), null)),
};
sb.Append("  \"front_place\": [\n" + string.Join(",\n", places.Select(p =>
    $"    {{\"region\":{Reg(p.R)},\"front\":{Area(p.Front)},\"back\":{Area(p.Back)},\"got\":{(IdCardDetector.FrontPlaceOnBack(p.R, p.Front, p.Back) is { } g ? Reg(g) : "null")}}}")) + "\n  ],\n");

// Layout.
var sides = new SizeD[] { card, portrait, new(7, 5), new(9, 2), new(2, 12), new(8, 10), new(2, 2), new(1, 0.5), new(0, 0), new(20, 20), new(8, 4.5), new(3, 4) };
var layouts = new List<string>();
foreach (var (pname, paper) in new[] { ("letter", letter), ("a4", a4), ("small", new SizeD(4, 6)) })
    foreach (var f in sides)
        foreach (SizeD? b in new SizeD?[] { null }.Concat(sides.Select(s => (SizeD?)s)))
        {
            var l = IdCardLayout.Place(f, b, paper);
            layouts.Add($"    {{\"paper\":\"{pname}\",\"front\":{Sz(f)},\"back\":{(b is { } bb ? Sz(bb) : "null")},\"got\":{{\"front\":{Rc(l.Front)},\"back\":{Rc(l.Back)},\"scale\":{F(l.Scale)},\"own\":{B(l.BackOnOwnPage)}}}}}");
        }
sb.Append("  \"layout\": [\n" + string.Join(",\n", layouts) + "\n  ],\n");
var turns = new List<string>();
foreach (var f in sides) foreach (var b in sides) turns.Add($"[{Sz(f)},{Sz(b)},{B(IdCardLayout.BackNeedsTurn(f, b))}]");
sb.Append("  \"needs_turn\": [" + string.Join(",", turns) + "],\n");

// Composer: sides drawn with a pattern so that a resample or a misplaced copy changes the sum.
IdCardSide Side(SizeD inches, int dpi, int seed)
{
    int w = (int)Math.Round(inches.Width * dpi, MidpointRounding.AwayFromZero), h = (int)Math.Round(inches.Height * dpi, MidpointRounding.AwayFromZero);
    var image = RgbaImage.Filled(w, h, 0, 0, 0);
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++)
        {
            int i = (y * w + x) * 4;
            image.Pixels[i] = (byte)((x * 7 + y * 3 + seed) & 255);
            image.Pixels[i + 1] = (byte)((x * 5 + y * 11 + seed * 2) & 255);
            image.Pixels[i + 2] = (byte)(((x ^ y) + seed * 3) & 255);
            image.Pixels[i + 3] = 255;
        }
    return new IdCardSide(image, dpi);
}
var composes = new List<(string Name, IdCardSide Front, IdCardSide? Back, int Dpi, SizeD Paper)>
{
    ("both_letter_300", Side(card, 300, 1), Side(card, 300, 2), 300, letter),
    ("two_pages_100", Side(new SizeD(7, 5), 100, 3), Side(new SizeD(7, 5), 100, 4), 100, letter),
    ("front_a4_300", Side(card, 300, 5), null, 300, a4),
    ("resample_150_to_300", Side(card, 150, 6), null, 300, letter),
    ("tiny_2400_to_600", Side(new SizeD(1, 0.5), 2400, 7), null, 600, a4),
    ("wide_shrunk_100", Side(new SizeD(9, 2), 100, 8), Side(card, 100, 9), 100, letter),
    ("tall_shrunk_100", Side(new SizeD(2, 12), 100, 10), Side(new SizeD(2, 12), 100, 11), 100, letter),
    ("portrait_back_200", Side(card, 200, 12), Side(portrait, 200, 13), 200, a4),
    ("down_to_100", Side(card, 300, 14), Side(card, 300, 15), 100, letter),
};
var cs = new List<string>();
foreach (var c in composes)
{
    var pages = IdCardComposer.Compose(c.Front, c.Back, c.Dpi, c.Paper);
    cs.Add($"    {{\"name\":\"{c.Name}\",\"dpi\":{c.Dpi},\"canvas\":[{IdCardComposer.CanvasSize(c.Paper, c.Dpi).Width},{IdCardComposer.CanvasSize(c.Paper, c.Dpi).Height}],\"pages\":[{string.Join(",", pages.Select(Img))}],\"preview\":{Img(IdCardComposer.ComposePreview(c.Front, c.Back, c.Dpi, c.Paper))}}}");
}
sb.Append("  \"compose\": [\n" + string.Join(",\n", cs) + "\n  ],\n");
sb.Append("  \"page_dpi\": [" + string.Join(",", new[] { 300, 600, 1200, 2400, 75, 0, -3 }.Select(d => $"[{d},{IdCardComposer.PageDpi(d)}]")) + "],\n");
var modes = Enum.GetValues<ColorMode>();
var pm = new List<string>();
foreach (var m in modes)
{
    pm.Add($"[\"{m}\",null,\"{IdCardComposer.PageColorMode(m, null)}\"]");
    foreach (var n in modes) pm.Add($"[\"{m}\",\"{n}\",\"{IdCardComposer.PageColorMode(m, n)}\"]");
}
sb.Append("  \"color_mode\": [" + string.Join(",", pm) + "],\n");

// Beds: flat rectangles on a light glass, as the tests draw them.
RgbaImage Bed(int dpi, double widthInches, double heightInches, params (PointD Center, SizeD Size, double Angle, byte R, byte G, byte B)[] items)
{
    int width = (int)Math.Round(widthInches * dpi), height = (int)Math.Round(heightInches * dpi);
    var image = RgbaImage.Filled(width, height, 245, 245, 245);
    foreach (var item in items)
    {
        double a = item.Angle * Math.PI / 180, cos = Math.Cos(a), sin = Math.Sin(a);
        double cx = item.Center.X * dpi, cy = item.Center.Y * dpi;
        double hw = item.Size.Width * dpi / 2, hh = item.Size.Height * dpi / 2;
        double reach = Math.Sqrt(hw * hw + hh * hh) + 2;
        int minX = Math.Max(0, (int)(cx - reach)), maxX = Math.Min(width - 1, (int)(cx + reach));
        int minY = Math.Max(0, (int)(cy - reach)), maxY = Math.Min(height - 1, (int)(cy + reach));
        for (int y = minY; y <= maxY; y++)
            for (int x = minX; x <= maxX; x++)
            {
                double dx = x + 0.5 - cx, dy = y + 0.5 - cy;
                double lx = dx * cos + dy * sin, ly = -dx * sin + dy * cos;
                if (Math.Abs(lx) > hw || Math.Abs(ly) > hh) continue;
                int i = (y * width + x) * 4;
                image.Pixels[i] = item.R; image.Pixels[i + 1] = item.G; image.Pixels[i + 2] = item.B;
            }
    }
    return image;
}
var beds = new List<(string Name, RgbaImage Bed, int Dpi, DetectedPhotoRegion? Fallback)>
{
    ("card_300", Bed(300, 6.5, 6.5, (new PointD(2.3, 1.7), card, 7, 40, 90, 160), (new PointD(1.2, 5.2), new SizeD(1, 1), 0, 60, 60, 60), (new PointD(4.6, 4.8), new SizeD(2.6, 2.6), -3, 170, 60, 40)), 300, null),
    ("empty_100", Bed(100, 6, 5), 100, null),
    ("passport_150", Bed(150, 8.5, 11, (new PointD(4, 3), new SizeD(4.92, 3.46), -4, 30, 120, 70)), 150, null),
    ("small_only_200", Bed(200, 6, 6, (new PointD(2, 2), new SizeD(2.0, 1.6), 0, 90, 30, 30)), 200, null),
    ("back_falls_back_200", Bed(200, 6, 6, (new PointD(4.5, 4.5), new SizeD(1.0, 1.0), 0, 90, 30, 30)), 200, Region(2, 2, 3.37, 2.125, 200, -5)),
    ("upright_card_100", Bed(100, 8.5, 11, (new PointD(3, 4), portrait, 0, 200, 200, 90)), 100, null),
};
var ds = new List<string>();
foreach (var (name, bed, dpi, fallback) in beds)
{
    var pick = IdCardDetector.Detect(bed, dpi, fallback);
    ds.Add($"    {{\"name\":\"{name}\",\"dpi\":{dpi},\"bed\":\"{Fnv(bed.Pixels)}\",\"fallback\":{(fallback is null ? "null" : Reg(fallback))},\"pick\":{Pick(pick)},\"cut\":{Img(IdCardDetector.Extract(bed, pick))}}}");
}
sb.Append("  \"detect\": [\n" + string.Join(",\n", ds) + "\n  ],\n");
sb.Append($"  \"names\": [\"{IdCardComposer.SideFileBase("ID card 2026-10-19", PageSide.Front)}\",\"{IdCardComposer.SideFileBase("ID card 2026-10-19", PageSide.Back)}\",\"{IdCardComposer.PageFileBase("ID card 2026-10-19")}\"]\n}}\n");
Console.Out.Write(sb.ToString());
